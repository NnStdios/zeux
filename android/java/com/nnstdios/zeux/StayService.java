package com.nnstdios.zeux;

import android.app.Notification;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;

/**
 * Keeps Zeux connected while it isn't on screen (Settings, Notifications: Stay connected).
 * It does nothing itself: Android leaves an app with a service like this one running, and asks
 * for the quiet notification that says so.
 */
public class StayService extends Service {
    static final String CHANNEL = "stay";

    @Override
    public int onStartCommand(Intent intent, int flags, int id) {
        PendingIntent tap = PendingIntent.getActivity(this, 0, new Intent(this, ZeuxActivity.class),
                PendingIntent.FLAG_IMMUTABLE);
        Notification n = new Notification.Builder(this, CHANNEL).setSmallIcon(R.drawable.note)
                .setContentTitle("Zeux is connected").setContentIntent(tap).setOngoing(true).build();
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(1, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_REMOTE_MESSAGING);
        } else {
            startForeground(1, n);
        }
        // (a Zeux that was ended isn't there to be connected)
        return START_NOT_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
