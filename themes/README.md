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
| `panel` | color | The panels (sidebar, chat, lists), with alpha: light `"#ffffff0f"`, dark `"#0000004d"`. Older themes give `glass` (the color) and `glass_alpha` (0–1) instead; both still work. |
| `panel_border` | color | Panel edges (also read as `glass_border`). |
| `sheen` | color | The light at the top of each panel (fades down). |
| `popup` | color | Base color of popovers: settings, menus, the switcher, profile cards. |
| `popup_style` | `"xray"`, `"blur"`, `"solid"` | What popovers show behind their tint. **xray** (default): the window's own background, not the app; live and free. On a translucent window, Settings and Add account are see-through to the desktop like Hyprland's xray, while the app around them stays (as a still snapshot with a hole where the dialog is, refreshed on theme changes and resizes). **blur**: a blurred snapshot of the app (taken when a popover opens, not live). **solid**: the app itself. |
| `popup_tint` | color | The tint over that (default: `popup`). |
| `popup_alpha` | 0–1 | How much the tint covers. 0 = no tint, only the edge. |
| `popup_blur` | px, 0–80 | Blur radius for `popup_style = "blur"`. |
| `popup_blur_passes` | 1–6 | Box-blur passes for the blur. 3 is close to a Gaussian, more is smoother. |
| `popup_grain` | 0–1 | Fine noise over popovers, as on frosted glass (default 0; 0.1–0.3 is subtle). |
| `popup_border` | color | Popover edges (default: `glass_border`). |
| `selection` | color | Selected text, with alpha (`"#56d8f559"`); default: the accent at 38 %. |
| `mention` | color | Messages that mention you (their tint and the bar on their left); default: `warning`. |
| `scrim` | color | The dimming behind modal popovers, with alpha. |
| `text`, `text_muted`, `text_faint` | color | Text, secondary text, hints. |
| `accent`, `accent_2` | color | Main accent (focus, buttons, links) and the second one. |
| `accent_gradient` | colors, or `{ angle, stops }` | The accent gradient (slider fills, file pictures): a list of colors spread evenly (`["#2e8799", "#2e9990"]`), or `{ angle = 135, stops = [["#2e8799", 0.0], ["#2e9990", 1.0]] }` with positions from 0 to 1. One stop is a solid colour; up to 4 are drawn (past that, the first three and the last); the angle is for the places drawn at an angle (sliders keep their direction). Default: `accent` to `accent_2` at 135°. Settings → Appearance edits it. |
| `shadow` | color | The outer shadow's colour (popovers, and islands when `shadow_islands`). |
| `danger`, `warning`, `success`, `idle` | color | Errors, warnings (and mentions, unless `mention` is set), online, idle. |
| `matrix`, `mumble`, `discord` | color | Protocol colors. |
| `radius` | px | Corner radius (smaller elements use a share of it). |
| `shadow_size`, `shadow_exponent` | px, 0.25–8 | The outer shadow (its colour is `shadow`; the colour's alpha is how dark it starts): how far it reaches (default 10) and how it fades, the opacity a share t of the way out being (1 − t)^exponent of the colour's (default 3; 1 fades evenly). The older `shadow_strength` still multiplies the colour's alpha. |
| `shadow_islands`, `shadow_popups` | true/false | Where the outer shadow shows: round the islands: the panes, and Settings, profiles and other dialogs over the app, and round popovers: menus and pickers (both on by default). Both are drawn with gradients, so a see-through panel isn't darkened from inside. |
| `inner_shadow` | color | The shadow inside the edge of islands and popovers (default `#00000066`). |
| `inner_shadow_size`, `inner_shadow_exponent`, `inner_shadow_islands`, `inner_shadow_popups` | | The same for the inner shadow (default 10 px, 3, both off). |
| `border_width` | 0–12 | Width in px of the edge line of panels, islands and popovers (default 1). The keyboard outline round an island is as wide, but never under 1 px. |
| `rounding_power` | 1–10 | Corner shape of panels and popovers, like Hyprland's `rounding_power`: 2 is a circle, higher is squarer (a squircle), lower cuts the corner. |
| `font` | text | UI font family, or `"system"` for the desktop's font (follows its changes). |
| `font_size` | px | Base text size. |
| `mono_font` | text | Code and key hints. |

Things you set in Settings (accent, gradient, font, size, radius, corner shape, panel color, popover
style, tint and blur) override
the theme. Picking a theme in the list clears those overrides.

## From a palette (as kosm does it)

Instead of every color, a theme can give a palette: `black`, `white` and any of the 12 hues
of a color wheel, 30° apart: `red`, `orange`, `yellow`, `lime`, `green`, `teal`, `cyan`,
`sky`, `blue`, `purple`, `magenta`, `pink`. Hues left out are mixed from their neighbours.
`[roles]` says what the colors mean; each is a palette name or a color of its own:

| Role | Default | Becomes |
|---|---|---|
| `background` | `black` (`white` in a light theme) | `bg`; `popup` and the panels are steps lighter (darker in light) |
| `foreground` | `white` (`black`) | `text`; `text_muted`, `text_faint` are it, quieter |
| `accent` | `cyan` | `accent`, and the first aurora color |
| `secondary` | `blue` | `accent_2`, the third aurora color |
| `tertiary` | `magenta` | the second aurora color |
| `error`, `warning`, `success`, `idle` | `red`, `yellow`, `green`, `orange` | `danger`, `warning`, `success`, `idle` |

Any key you set yourself wins over what the palette gives it. `dark` follows the background
when left out. The built-in Krystallos is one:

```toml
name = "Krystallos"
window_alpha = 0.5

[palette]
black = "#041c26"
white = "#a3c5cc"
red = "#993d48"
yellow = "#7a993d"
green = "#3d9960"
cyan = "#2e9990"
blue = "#2e8799"
magenta = "#845c99"

[roles]
accent = "blue"
secondary = "cyan"
```

The tables come last in the file: in TOML every key after `[palette]` belongs to it.

## Example

```toml
name = "Deep Sea"
bg = "#04101a"
aurora = ["#00b4a0", "#2563eb", "#7c3aed"]
aurora_strength = 0.6
panel = "#0000004d"
popup = "#0b1a26"
popup_style = "xray"
popup_alpha = 0.55
text = "#eaf6ff"
accent = "#3df5b0"
radius = 16
```
