# Zeux themes

A theme is one `.toml` file. Put it in any of these folders:

- your themes folder: `%LOCALAPPDATA%\Zeux\themes` on Windows, `~/.config/zeux/themes` elsewhere
  (Settings → Appearance shows the path and has an "Open folder" button);
- `themes/` next to the Zeux binary;
- `themes/` in the current directory.

Zeux watches these folders. Saving a file updates the theme list right away, and if that
theme is the one in use, the window changes with it. No restart, no "reload" click.
A file with an error is skipped (the error is printed on stderr).

Every key is optional. Whatever is missing falls back to the dark defaults (or the light ones
with `dark = false`). The file name is the theme's name unless `name` is set.
Colors are `#rrggbb` or `#rrggbbaa`.

"Save current as theme file" in Settings → Appearance writes the look you have now into
your themes folder, with every key filled in: a good start for a new theme.

## Keys

| Key | Type | What it does |
| --- | --- | --- |
| `name` | text | Name in the theme picker. |
| `dark` | bool | Dark (default) or light theme. Also picks the fallbacks. |
| `bg` | color | Window background. |
| `aurora` | 3 colors | The soft color blobs behind the panels. |
| `aurora_strength` | 0–1 | How strong those blobs are. |
| `window_alpha` | 0–1 | With a translucent window: how much `bg` covers the system blur. |
| `glass` | color | Tint of the panels. |
| `glass_alpha` | 0–1 | Opacity of the panels. |
| `glass_border` | color | Panel edges. |
| `sheen` | color | The light at the top of each panel (fades down). |
| `popup` | color | Base color of popovers: settings, menus, the switcher, profile cards. |
| `popup_style` | `"xray"`, `"blur"`, `"solid"` | What popovers show behind their tint. **xray** (default): the window's own background, not the app; live and free. On a translucent window, Settings and Add account are see-through to the desktop like Hyprland's xray, while the app around them stays (as a still snapshot with a hole where the dialog is, refreshed on theme changes and resizes). **blur**: a blurred snapshot of the app (taken when a popover opens, not live). **solid**: the app itself. |
| `popup_tint` | color | The tint over that (default: `popup`). |
| `popup_alpha` | 0–1 | How much the tint covers. 0 = no tint, only the edge. |
| `popup_blur` | px, 0–80 | Blur radius for `popup_style = "blur"`. |
| `popup_blur_passes` | 1–6 | Box-blur passes for the blur. 3 is close to a Gaussian, more is smoother. |
| `popup_border` | color | Popover edges (default: `glass_border`). |
| `selection` | color | Selected text, with alpha (`"#56d8f559"`); default: the accent at 38 %. |
| `scrim` | color | The dimming behind modal popovers, with alpha. |
| `text`, `text_muted`, `text_faint` | color | Text, secondary text, hints. |
| `text_shadow` | color | A soft shadow 1 px under message text, with alpha (`"#00000059"`). Leave it out (or alpha 0) for none. |
| `text_glow` | color | A faint glow around the letters of message text, with alpha (`"#ffffff0d"`). Leave it out for none. |
| `text_glow_size` | number | How far the glow reaches, px (0.5–6, default 1.5). |
| `accent`, `accent_2` | color | Main accent (focus, buttons, links) and the second one. |
| `shadow` | color | Popover shadows. |
| `danger`, `warning`, `success`, `idle` | color | Errors, mentions, online, idle. |
| `matrix`, `mumble`, `discord` | color | Protocol colors. |
| `radius` | px | Corner radius (smaller elements use a share of it). |
| `rounding_power` | 1–10 | Corner shape of panels and popovers, like Hyprland's `rounding_power`: 2 is a circle, higher is squarer (a squircle), lower cuts the corner. |
| `font` | text | UI font family, or `"system"` for the desktop's font (follows its changes). |
| `font_size` | px | Base text size. |
| `mono_font` | text | Code and key hints. |

Things you set in Settings (accent, font, size, radius, corner shape, panel opacity, popover
style, tint and blur) override
the theme. Picking a theme in the list clears those overrides.

## Example

```toml
name = "Deep Sea"
bg = "#04101a"
aurora = ["#00b4a0", "#2563eb", "#7c3aed"]
aurora_strength = 0.6
glass_alpha = 0.06
popup = "#0b1a26"
popup_style = "xray"
popup_alpha = 0.55
text = "#eaf6ff"
accent = "#3df5b0"
radius = 16
```
