package com.nnstdios.zeux;

import android.Manifest;
import android.app.AlertDialog;
import android.app.NativeActivity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.ActivityNotFoundException;
import android.content.BroadcastReceiver;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.ComponentName;
import android.content.ContentResolver;
import android.content.ContentUris;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Rect;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.Icon;
import android.graphics.fonts.Font;
import android.graphics.text.PositionedGlyphs;
import android.graphics.text.TextRunShaper;
import android.net.ConnectivityManager;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.PowerManager;
import android.provider.MediaStore;
import android.provider.OpenableColumns;
import android.provider.Settings;
import android.text.InputType;
import android.util.Log;
import android.util.Size;
import android.view.DisplayCutout;
import android.view.HapticFeedbackConstants;
import android.view.View;
import android.view.ViewStructure;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.autofill.AutofillManager;
import android.view.WindowManager;
import android.webkit.MimeTypeMap;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.ByteBuffer;
import java.nio.channels.FileChannel;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;

/**
 * Zeux's window on Android. The app itself is Rust (libzeux_ui.so, android_main in
 * src/android/mod.rs); this is what only Java can ask of the system. The methods without a
 * comment of their own are called from src/android/mod.rs, on its thread.
 */
public class ZeuxActivity extends NativeActivity {
    private static final String TAG = "zeux";
    static final String CHAT = "chat";
    private static final String ACCOUNT = "account";
    private static final String ROOM = "room";
    private static final int PICK = 1;
    private static final int ASKED = 2;
    private static final int GALLERY = 3;
    private volatile String galleryRun = "";

    static {
        // (NativeActivity loads it too, but only a library loaded here finds the native methods)
        System.loadLibrary("zeux_ui");
    }

    private ClipboardManager clipboard;

    /** The files picked, as copies in Zeux's cache; none: nothing was. */
    private static native void picked(String[] paths);

    /** A notification of this chat was tapped. */
    private static native void opened(String account, String room);

    /** Text or files shared to Zeux from another app. */
    private static native void shared(String text, String[] paths);

    /** Back, pressed while nothing in Zeux had the keyboard. */
    private static native void back();

    /** A user name and password, from the dialog askLogin opened. */
    private static native void signIn(String user, String password);

    /** Some of the phone's pictures and videos ("id, length, small picture", tabs between). */
    private static native void galleryCame(String run, String[] items, boolean last);

    /** Android's question whether Zeux may see them was answered. */
    private static native void galleryAnswered();

    /** Android's list of apps without battery limits is another now. */
    private static native void limitsChanged();

    private final BroadcastReceiver limits = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            limitsChanged();
        }
    };

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        clipboard = getSystemService(ClipboardManager.class);
        // edge to edge: Zeux keeps clear of the bars itself (Slint's safe-area-insets)
        getWindow().setDecorFitsSystemWindows(false);
        NotificationChannel chats = new NotificationChannel(CHAT, "Messages", NotificationManager.IMPORTANCE_HIGH);
        NotificationChannel stay = new NotificationChannel(StayService.CHANNEL, "Staying connected", NotificationManager.IMPORTANCE_MIN);
        stay.setShowBadge(false);
        notes().createNotificationChannel(chats);
        notes().createNotificationChannel(stay);
        if (Build.VERSION.SDK_INT >= 33 && !has(Manifest.permission.POST_NOTIFICATIONS)) {
            requestPermissions(new String[] { Manifest.permission.POST_NOTIFICATIONS }, ASKED);
        }
        // (sent by the system alone; its name isn't in the SDK)
        IntentFilter changed = new IntentFilter("android.os.action.POWER_SAVE_WHITELIST_CHANGED");
        if (Build.VERSION.SDK_INT >= 33) {
            registerReceiver(limits, changed, Context.RECEIVER_NOT_EXPORTED);
        } else {
            registerReceiver(limits, changed);
        }
        // (not again when Android opens the same activity anew)
        if (state == null) {
            read(getIntent());
        }
    }

    @Override
    protected void onDestroy() {
        unregisterReceiver(limits);
        super.onDestroy();
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        read(intent);
    }

    /** What Zeux was opened with: a notification's chat, or something shared to it. */
    private void read(Intent i) {
        if (i == null) {
            return;
        }
        if (i.hasExtra(ROOM)) {
            opened(i.getStringExtra(ACCOUNT), i.getStringExtra(ROOM));
            return;
        }
        String action = i.getAction();
        if (!Intent.ACTION_SEND.equals(action) && !Intent.ACTION_SEND_MULTIPLE.equals(action)) {
            return;
        }
        String text = i.getStringExtra(Intent.EXTRA_TEXT);
        List<Uri> files = new ArrayList<>();
        if (Intent.ACTION_SEND.equals(action)) {
            Uri one = i.getParcelableExtra(Intent.EXTRA_STREAM);
            if (one != null) {
                files.add(one);
            }
        } else {
            List<Uri> many = i.getParcelableArrayListExtra(Intent.EXTRA_STREAM);
            if (many != null) {
                files.addAll(many);
            }
        }
        in(() -> shared(text == null ? "" : text, copies(files)));
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request != PICK) {
            return;
        }
        List<Uri> uris = new ArrayList<>();
        if (result == RESULT_OK && data != null) {
            ClipData many = data.getClipData();
            if (many != null) {
                for (int i = 0; i < many.getItemCount(); i++) {
                    uris.add(many.getItemAt(i).getUri());
                }
            } else if (data.getData() != null) {
                uris.add(data.getData());
            }
        }
        in(() -> picked(copies(uris)));
    }

    private static String[] galleryRights() {
        if (Build.VERSION.SDK_INT >= 34) {
            return new String[] { Manifest.permission.READ_MEDIA_IMAGES, Manifest.permission.READ_MEDIA_VIDEO,
                Manifest.permission.READ_MEDIA_VISUAL_USER_SELECTED };
        }
        if (Build.VERSION.SDK_INT >= 33) {
            return new String[] { Manifest.permission.READ_MEDIA_IMAGES, Manifest.permission.READ_MEDIA_VIDEO };
        }
        return new String[] { Manifest.permission.READ_EXTERNAL_STORAGE };
    }

    /** Whether Zeux may see the phone's pictures: "all", "some" (those the user picked), "none". */
    public String galleryAccess() {
        String[] rights = galleryRights();
        if (has(rights[0])) {
            return "all";
        }
        return Build.VERSION.SDK_INT >= 34 && has(rights[2]) ? "some" : "none";
    }

    public void galleryAllow() {
        runOnUiThread(() -> requestPermissions(galleryRights(), GALLERY));
    }

    /** Asks again, or opens Zeux's page in the settings where Android doesn't ask any more. */
    public boolean galleryPage() {
        runOnUiThread(() -> {
            if ("some".equals(galleryAccess()) || shouldShowRequestPermissionRationale(galleryRights()[0])) {
                requestPermissions(galleryRights(), GALLERY);
            } else {
                appPage();
            }
        });
        return true;
    }

    @Override
    public void onRequestPermissionsResult(int request, String[] permissions, int[] results) {
        super.onRequestPermissionsResult(request, permissions, results);
        if (request == GALLERY) {
            galleryAnswered();
        }
    }

    /**
     * `count` of the phone's pictures and videos from the `from`th on, in the `order` "newest" or
     * "oldest" first (galleryCame). That goes by when they were taken, which only a file with a
     * date in it has, and else by the file's own date: when it came to this phone says little (all
     * of them on one day, with a new phone). `run`: which listing it is, told with each part.
     */
    public void gallery(String from, String count, String order, String run) {
        // (from the start again: what was being listed before stops)
        galleryRun = run;
        in(() -> {
            Uri files = MediaStore.Files.getContentUri(MediaStore.VOLUME_EXTERNAL);
            String[] columns = { MediaStore.Files.FileColumns._ID, MediaStore.Files.FileColumns.MEDIA_TYPE, MediaStore.Files.FileColumns.DURATION };
            Bundle how = new Bundle();
            how.putString(ContentResolver.QUERY_ARG_SQL_SELECTION, MediaStore.Files.FileColumns.MEDIA_TYPE + " IN ("
                + MediaStore.Files.FileColumns.MEDIA_TYPE_IMAGE + "," + MediaStore.Files.FileColumns.MEDIA_TYPE_VIDEO + ")");
            String way = order.equals("oldest") ? " ASC" : " DESC";
            how.putString(ContentResolver.QUERY_ARG_SQL_SORT_ORDER, "COALESCE(" + MediaStore.Files.FileColumns.DATE_TAKEN + ","
                + MediaStore.Files.FileColumns.DATE_MODIFIED + "*1000)" + way + "," + MediaStore.Files.FileColumns._ID + way);
            how.putInt(ContentResolver.QUERY_ARG_LIMIT, Integer.parseInt(count));
            how.putInt(ContentResolver.QUERY_ARG_OFFSET, Integer.parseInt(from));
            List<String> out = new ArrayList<>();
            File dir = new File(getCacheDir(), "gallery");
            dir.mkdirs();
            try (Cursor c = getContentResolver().query(files, columns, how, null)) {
                while (c != null && c.moveToNext()) {
                    if (!run.equals(galleryRun)) {
                        return;
                    }
                    boolean video = c.getInt(1) == MediaStore.Files.FileColumns.MEDIA_TYPE_VIDEO;
                    String id = (video ? "v" : "i") + c.getLong(0);
                    long s = video ? Math.max(1, c.getLong(2) / 1000) : 0;
                    String length = !video ? "" : s >= 3600 ? String.format(Locale.ROOT, "%d:%02d:%02d", s / 3600, s / 60 % 60, s % 60)
                        : String.format(Locale.ROOT, "%d:%02d", s / 60, s % 60);
                    out.add(id + "\t" + length + "\t" + small(id, dir));
                    // (a few at a time: making the small ones takes a while the first time)
                    if (out.size() == 12) {
                        galleryCame(run, out.toArray(new String[0]), false);
                        out.clear();
                    }
                }
            } catch (RuntimeException e) {
                Log.w(TAG, "can't list the pictures", e);
            }
            galleryCame(run, out.toArray(new String[0]), true);
        });
    }

    private static Uri media(String id) {
        Uri all = id.startsWith("v") ? MediaStore.Video.Media.EXTERNAL_CONTENT_URI : MediaStore.Images.Media.EXTERNAL_CONTENT_URI;
        return ContentUris.withAppendedId(all, Long.parseLong(id.substring(1)));
    }

    /** The file with its small picture, made once; "" if it has none. */
    private String small(String id, File dir) {
        File to = new File(dir, id + ".jpg");
        if (to.length() > 0) {
            return to.getPath();
        }
        try {
            Bitmap b = getContentResolver().loadThumbnail(media(id), new Size(256, 256), null);
            try (OutputStream o = new FileOutputStream(to)) {
                b.compress(Bitmap.CompressFormat.JPEG, 80, o);
            }
            b.recycle();
            return to.getPath();
        } catch (IOException | RuntimeException e) {
            to.delete();
            return "";
        }
    }

    /** These of them are what was picked. */
    public void galleryPick(String ids) {
        in(() -> {
            List<Uri> uris = new ArrayList<>();
            for (String id : ids.split("\n")) {
                uris.add(media(id));
            }
            picked(copies(uris));
        });
    }

    private static void in(Runnable work) {
        new Thread(work, "zeux-files").start();
    }

    /** Copies in Zeux's cache: the rest of Zeux works with files, not with what others offer. */
    private String[] copies(List<Uri> uris) {
        List<String> out = new ArrayList<>();
        int n = 0;
        for (Uri u : uris) {
            // (Zeux's own files are not another app's to hand it)
            if (!"content".equals(u.getScheme()) || FileOut.AUTHORITY.equals(u.getAuthority())) {
                continue;
            }
            File dir = new File(getCacheDir(), "picked/" + System.currentTimeMillis() + "-" + n++);
            File to = new File(dir, name(u));
            if (!dir.mkdirs()) {
                continue;
            }
            try (InputStream from = getContentResolver().openInputStream(u); OutputStream o = new FileOutputStream(to)) {
                byte[] b = new byte[1 << 16];
                for (int r; (r = from.read(b)) > 0;) {
                    o.write(b, 0, r);
                }
                out.add(to.getPath());
            } catch (Exception e) {
                Log.w(TAG, "can't read what was picked", e);
            }
        }
        return out.toArray(new String[0]);
    }

    private String name(Uri u) {
        String name = null;
        try (Cursor c = getContentResolver().query(u, new String[] { OpenableColumns.DISPLAY_NAME }, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                name = c.getString(0);
            }
        } catch (RuntimeException e) {
            Log.w(TAG, "no name for what was picked", e);
        }
        // (a name another app gave: no folders in it)
        name = name == null ? "" : name.replaceAll("[/\\\\\\x00-\\x1f]", "_").trim();
        return name.isEmpty() || name.equals(".") || name.equals("..") ? "file" : name;
    }

    public boolean autofills() {
        AutofillManager m = getSystemService(AutofillManager.class);
        return m != null && m.isEnabled();
    }

    /** The name of the app that fills other apps' fields here. */
    private String filler() {
        try {
            ComponentName c = getSystemService(AutofillManager.class).getAutofillServiceComponentName();
            return c == null ? "" : getPackageManager().getApplicationInfo(c.getPackageName(), 0).loadLabel(getPackageManager()).toString();
        } catch (PackageManager.NameNotFoundException | RuntimeException e) {
            return "";
        }
    }

    // Zeux draws its own text fields, and a password manager fills only Android's
    public void askLogin(String server) {
        runOnUiThread(() -> {
            AutofillManager filling = getSystemService(AutofillManager.class);
            String by = filler().isEmpty() ? "Your password manager" : filler();
            TextView note = new TextView(this);
            note.setText("Waiting for " + (filler().isEmpty() ? "your password manager" : by) + "…");
            // (the password manager looks for the server's entry, as if this were its web page)
            String site = server.replaceFirst("^[a-z]+://", "").replaceFirst("[/:].*$", "");
            LinearLayout both = new LinearLayout(this) {
                @Override
                public void dispatchProvideAutofillStructure(ViewStructure s, int flags) {
                    super.dispatchProvideAutofillStructure(s, flags);
                    s.setWebDomain(site);
                }
            };
            EditText user = field("User name", View.AUTOFILL_HINT_USERNAME, InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
            EditText password = field("Password", View.AUTOFILL_HINT_PASSWORD, InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
            both.setOrientation(LinearLayout.VERTICAL);
            int side = (int) (20 * getResources().getDisplayMetrics().density);
            both.setPadding(side, side / 2, side, 0);
            both.addView(note);
            both.addView(user);
            both.addView(password);
            AutofillManager.AutofillCallback heard = new AutofillManager.AutofillCallback() {
                @Override
                public void onAutofillEvent(View view, int event) {
                    note.setText(event == EVENT_INPUT_UNAVAILABLE
                        ? by + " offers nothing for " + site + ". It goes by the address in an entry. Or type it in here."
                        : "Pick the entry " + by + " offers, above the keyboard or at the field.");
                }
            };
            filling.registerCallback(heard);
            AlertDialog d = new AlertDialog.Builder(this, android.R.style.Theme_DeviceDefault_Dialog_Alert)
                .setTitle("Sign in to " + server)
                .setView(both)
                .setNegativeButton("Cancel", null)
                // (Android asks one app, Google's until another is chosen)
                .setNeutralButton("Another app…", (x, y) -> {
                    try {
                        startActivity(new Intent(Settings.ACTION_REQUEST_SET_AUTOFILL_SERVICE, Uri.parse("package:" + getPackageName())));
                    } catch (ActivityNotFoundException e) {
                        startActivity(new Intent(Settings.ACTION_SETTINGS));
                    }
                })
                .setPositiveButton("Fill in", (x, y) -> {
                    String u = user.getText().toString(), p = password.getText().toString();
                    in(() -> signIn(u, p));
                })
                .create();
            d.setOnShowListener(x -> {
                user.requestFocus();
                filling.requestAutofill(user);
            });
            d.setOnDismissListener(x -> filling.unregisterCallback(heard));
            // (a tap beside it, with the keyboard moving it about, would lose what is typed)
            d.setCanceledOnTouchOutside(false);
            // (most keyboards show the entries above their keys, and only there)
            d.getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE);
            d.show();
        });
    }

    private EditText field(String label, String hint, int type) {
        EditText e = new EditText(this);
        e.setHint(label);
        // (before the type, or a password would show)
        e.setSingleLine();
        e.setInputType(type);
        e.setAutofillHints(hint);
        e.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_YES);
        return e;
    }

    public void pick(boolean many, boolean pictures) {
        runOnUiThread(() -> {
            Intent i = new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE);
            i.setType(pictures ? "image/*" : "*/*").putExtra(Intent.EXTRA_ALLOW_MULTIPLE, many);
            try {
                startActivityForResult(i, PICK);
            } catch (ActivityNotFoundException e) {
                in(() -> picked(new String[0]));
            }
        });
    }

    /** A link in the browser, or a file of Zeux's in the app that opens its kind. */
    public void open(String what) {
        runOnUiThread(() -> {
            Intent i = new Intent(Intent.ACTION_VIEW);
            if (what.startsWith("/")) {
                Uri u = FileOut.uri(new File(what));
                i.setDataAndType(u, mime(what)).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            } else {
                i.setData(Uri.parse(what));
            }
            try {
                startActivity(i);
            } catch (ActivityNotFoundException | SecurityException e) {
                Toast.makeText(this, "Nothing here opens this", Toast.LENGTH_SHORT).show();
            }
        });
    }

    private List<ResolveInfo> openers(String url) {
        Intent i = new Intent(Intent.ACTION_VIEW, Uri.parse(url)).addCategory(Intent.CATEGORY_BROWSABLE);
        // (all: without it only those the phone's settings let open such links)
        return getPackageManager().queryIntentActivities(i, PackageManager.MATCH_ALL);
    }

    /** The apps that open one of these links: activity, name, "browser" if it opens any page, icon's file. */
    public String linkApps(String urls) {
        Set<String> browsers = new HashSet<>(), seen = new HashSet<>();
        for (ResolveInfo r : openers("https://zeux.invalid/")) {
            browsers.add(r.activityInfo.packageName);
        }
        StringBuilder out = new StringBuilder();
        for (String url : urls.split("\n")) {
            for (ResolveInfo r : openers(url)) {
                String app = r.activityInfo.packageName;
                if (app.equals(getPackageName()) || !r.activityInfo.exported || !seen.add(app)) {
                    continue;
                }
                String name = r.activityInfo.applicationInfo.loadLabel(getPackageManager()).toString().replaceAll("\\s+", " ");
                out.append(new ComponentName(app, r.activityInfo.name).flattenToString()).append('\t').append(name).append('\t')
                    .append(browsers.contains(app) ? "browser" : "").append('\t').append(iconFile(r, app)).append('\n');
            }
        }
        return out.toString();
    }

    /** An app's icon as a file, made once for each of its versions. */
    private String iconFile(ResolveInfo r, String app) {
        try {
            File dir = new File(getCacheDir(), "appicons");
            File to = new File(dir, app + "-" + getPackageManager().getPackageInfo(app, 0).lastUpdateTime + ".png");
            if (to.length() == 0) {
                dir.mkdirs();
                Bitmap b = Bitmap.createBitmap(128, 128, Bitmap.Config.ARGB_8888);
                Drawable d = r.activityInfo.applicationInfo.loadIcon(getPackageManager());
                d.setBounds(0, 0, 128, 128);
                d.draw(new Canvas(b));
                try (OutputStream o = new FileOutputStream(to)) {
                    b.compress(Bitmap.CompressFormat.PNG, 100, o);
                }
                b.recycle();
            }
            return to.getPath();
        } catch (IOException | PackageManager.NameNotFoundException | RuntimeException e) {
            return "";
        }
    }

    /** A link in this app, whatever the phone's settings say of its links. */
    public boolean openIn(String app, String url) {
        ComponentName c = ComponentName.unflattenFromString(app);
        if (c == null) {
            return false;
        }
        try {
            startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(url)).addCategory(Intent.CATEGORY_BROWSABLE).setComponent(c).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
            return true;
        } catch (ActivityNotFoundException | SecurityException e) {
            return false;
        }
    }

    static String mime(String path) {
        int dot = path.lastIndexOf('.');
        String ext = dot < 0 ? "" : path.substring(dot + 1).toLowerCase(Locale.ROOT);
        String m = MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext);
        return m == null ? "application/octet-stream" : m;
    }

    public void copy(String text) {
        ClipData c = ClipData.newPlainText("Zeux", text);
        runOnUiThread(() -> clipboard.setPrimaryClip(c));
    }

    public void copyFile(String path) {
        ClipData c = ClipData.newUri(getContentResolver(), "Zeux", FileOut.uri(new File(path)));
        runOnUiThread(() -> clipboard.setPrimaryClip(c));
    }

    /** (Not through Java's own thread: that one may be waiting for Zeux's just then.) */
    public String paste() {
        ClipData c = clipboard.getPrimaryClip();
        CharSequence s = c == null || c.getItemCount() == 0 ? null : c.getItemAt(0).getText();
        return s == null ? "" : s.toString();
    }

    public boolean metered() {
        return getSystemService(ConnectivityManager.class).isActiveNetworkMetered();
    }

    /** Whether Zeux may use the microphone; when not, it's asked for (the next try has it). */
    public boolean microphone() {
        if (has(Manifest.permission.RECORD_AUDIO)) {
            return true;
        }
        runOnUiThread(() -> requestPermissions(new String[] { Manifest.permission.RECORD_AUDIO }, ASKED));
        return false;
    }

    private boolean has(String permission) {
        return checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED;
    }

    /** Back while nothing in Zeux had the keyboard: the same as with it, never the end of Zeux. */
    @Override
    public void onBackPressed() {
        back();
    }

    public void buzz() {
        runOnUiThread(() -> getWindow().getDecorView().performHapticFeedback(HapticFeedbackConstants.LONG_PRESS));
    }

    public void bars(boolean show) {
        runOnUiThread(() -> {
            WindowInsetsController c = getWindow().getInsetsController();
            if (c == null) {
                return;
            }
            c.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
            if (show) {
                c.show(WindowInsets.Type.systemBars());
            } else {
                c.hide(WindowInsets.Type.systemBars());
            }
        });
    }

    /**
     * Where the camera is in the screen, in pixels: the left, right and bottom of the one at its
     * top, and how far those at its left and right side come in. All 0: nowhere.
     */
    public String hole() {
        WindowInsets all = getWindow().getDecorView().getRootWindowInsets();
        DisplayCutout c = all == null ? null : all.getDisplayCutout();
        if (c == null) {
            return "0 0 0 0 0";
        }
        Rect top = c.getBoundingRectTop();
        return top.left + " " + top.right + " " + top.bottom + " " + c.getSafeInsetLeft() + " " + c.getSafeInsetRight();
    }

    public void home() {
        runOnUiThread(() -> moveTaskToBack(true));
    }

    public void stay(boolean on) {
        Intent i = new Intent(this, StayService.class);
        runOnUiThread(() -> {
            try {
                if (on) {
                    startForegroundService(i);
                } else {
                    stopService(i);
                }
            } catch (RuntimeException e) {
                // (Android lets it start only while Zeux is on screen)
                Log.w(TAG, "can't stay connected", e);
            }
        });
    }

    /** Whether Zeux may go on in the background: Doze (the phone lying still) leaves it alone. */
    public boolean unlimited() {
        return getSystemService(PowerManager.class).isIgnoringBatteryOptimizations(getPackageName());
    }

    /** Android asks the user whether it may. */
    public void askUnlimited() {
        show(new Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.fromParts("package", getPackageName(), null)));
    }

    /** Whether it is a Xiaomi, Redmi or POCO phone, whose system closes apps by rules of its own. */
    public boolean xiaomi() {
        return "xiaomi".equalsIgnoreCase(Build.MANUFACTURER);
    }

    /** Zeux's page in the phone's settings (a Xiaomi's has its Autostart and Battery saver). */
    public void appPage() {
        show(new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", getPackageName(), null)));
    }

    private void show(Intent i) {
        runOnUiThread(() -> {
            try {
                startActivity(i);
            } catch (ActivityNotFoundException | SecurityException e) {
                Log.w(TAG, "can't open " + i.getAction(), e);
            }
        });
    }

    /**
     * The files of the font the phone writes its own apps in, one for each weight Zeux uses (all
     * the same one where a font has every weight in it). By what Android draws a text with: the
     * lists of fonts it has name neither the one a phone's maker put in nor one picked in its
     * settings. A font that isn't a file Zeux may read is copied to `dir`.
     */
    public String[] systemFont(String dir) {
        List<String> files = new ArrayList<>();
        if (Build.VERSION.SDK_INT < 31) {
            return new String[0]; // (Android 11 can't say)
        }
        for (int weight : new int[] { 400, 600, 700, 800 }) {
            try {
                Paint p = new Paint();
                p.setTypeface(Typeface.create(Typeface.DEFAULT, weight, false));
                PositionedGlyphs g = TextRunShaper.shapeTextRun("Zeux", 0, 4, 0, 4, 0, 0, false, p);
                if (g.glyphCount() > 0) {
                    String file = file(g.getFont(0), dir);
                    if (!files.contains(file)) {
                        files.add(file);
                    }
                }
            } catch (IOException | RuntimeException e) {
                Log.w(TAG, "can't read the phone's font", e);
            }
        }
        return files.toArray(new String[0]);
    }

    private static String file(Font f, String dir) throws IOException {
        File is = f.getFile();
        if (is != null && is.canRead()) {
            return is.getPath();
        }
        ByteBuffer b = f.getBuffer().duplicate();
        b.rewind();
        // (a font of the same length has other tables, so another start)
        ByteBuffer head = b.duplicate();
        head.limit(Math.min(b.limit(), 4096));
        File copy = new File(dir, "phone-" + b.limit() + "-" + Integer.toHexString(head.hashCode()) + ".ttf");
        if (copy.length() != b.limit()) {
            new File(dir).mkdirs();
            try (FileChannel out = new FileOutputStream(copy).getChannel()) {
                while (b.hasRemaining()) {
                    out.write(b);
                }
            }
        }
        return copy.getPath();
    }

    private NotificationManager notes() {
        return getSystemService(NotificationManager.class);
    }

    /** One for each chat, `account` and `room` being whose; a newer one takes its place. */
    public void note(String account, String room, String title, String body, String picture) {
        Intent open = new Intent(this, ZeuxActivity.class).setAction(Intent.ACTION_MAIN)
                .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_NEW_TASK)
                .putExtra(ACCOUNT, account).putExtra(ROOM, room);
        String tag = account + "\n" + room;
        PendingIntent tap = PendingIntent.getActivity(this, tag.hashCode(), open,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        Notification.Builder n = new Notification.Builder(this, CHAT).setSmallIcon(R.drawable.note)
                .setContentTitle(title).setContentText(body).setStyle(new Notification.BigTextStyle().bigText(body))
                .setCategory(Notification.CATEGORY_MESSAGE).setAutoCancel(true).setContentIntent(tap);
        Bitmap face = picture.isEmpty() ? null : BitmapFactory.decodeFile(picture);
        if (face != null) {
            n.setLargeIcon(Icon.createWithBitmap(face));
        }
        notes().notify(tag, 1, n.build());
    }

    public void noteAway(String account, String room) {
        notes().cancel(account + "\n" + room, 1);
    }
}
