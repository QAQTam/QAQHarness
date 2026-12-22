---
name: qaqh-theme
description: Create, customize, and install QAQHarness desktop (qaqh-gpui) themes with semantic color palettes and layered SVG/PNG/JPEG/WebP backgrounds.
metadata:
  short-description: Author QAQHarness desktop theme packs and layered backgrounds
---

# QAQHarness Desktop Theme Authoring (`qaqh-gpui`)

Use this skill whenever the user asks to create, edit, port, or troubleshoot a QAQHarness desktop theme, color palette, or layered background/wallpaper.

## 1. Where External Themes Live

External themes are loaded from the `themes/` directory next to `settings.json`:
- **Windows**: `%APPDATA%\qaqh-gpui\themes\<theme-id>\theme.json` (or `%XDG_CONFIG_HOME%\qaqh-gpui\themes\<theme-id>\theme.json` if `XDG_CONFIG_HOME` is set)
- **macOS / Linux**: `${XDG_CONFIG_HOME:-~/.config}/qaqh-gpui/themes/<theme-id>/theme.json`

Directory layout for a theme pack with local artwork:

```text
themes/
└── sakura-study/
    ├── theme.json
    └── layers/
        ├── scene_light.svg
        ├── scene_dark.svg
        └── branch_tr.svg
```

- Single-file palette-only themes can also live directly at `themes/<theme-id>.json`.
- After creating or editing files, tell the user to click **重载主题** in **设置 → 外观** (or select the theme from the theme picker). No app restart is required.

## 2. `theme.json` Schema

All fields inside `light`, `dark`, and `background` are optional; omitted palette slots inherit from the Warm Paper light/dark baseline.

```json
{
  "id": "sakura-study",
  "name": "樱花书房",
  "description": "柔和春樱和纸与夜樱书桌，边缘花枝点缀",
  "author": "YourName",
  "light": {
    "bg": "#F6F1EE",
    "chrome": "#F6F1EEC8",
    "stage": "#FAF6F3",
    "surface_subtle": "#EFE7E2",
    "panel": "#F3ECE8",
    "card": "#FFFCFA",
    "card_hover": "#FBF4F0",
    "bubble": "#F0E7E2",
    "btn": "#ECE2DC",
    "btn_hover": "#E2D5CD",
    "selected": "#F1E2E5",
    "accent": "#B34B67",
    "accent_hover": "#963953",
    "accent_soft": "#B34B671C",
    "accent_bg": "#F4E4E8",
    "on_accent": "#FFF9FA",
    "code_bg": "#EFE7E2"
  },
  "dark": {
    "bg": "#151216",
    "chrome": "#151216C4",
    "stage": "#1A161B",
    "surface_subtle": "#231E25",
    "panel": "#171419",
    "card": "#231E26",
    "card_hover": "#2B242F",
    "bubble": "#27212A",
    "btn": "#29232D",
    "btn_hover": "#342C39",
    "selected": "#342530",
    "text": "#F4EEF2",
    "dim": "#B8ABB5",
    "faint": "#80737E",
    "accent": "#E899B0",
    "accent_hover": "#F2B0C3",
    "accent_soft": "#E899B024",
    "accent_bg": "#32222B",
    "on_accent": "#171216",
    "code_bg": "#1F1A22"
  },
  "background": {
    "default_opacity": 0.85,
    "default_blur_px": 2.0,
    "default_scrim": 0.72,
    "layers": [
      {
        "source": "layers/scene_light.svg",
        "fit": "cover",
        "anchor": "center",
        "opacity": 0.88,
        "blur_px": 1.5,
        "appearance": "light",
        "enabled": true
      },
      {
        "source": "layers/scene_dark.svg",
        "fit": "cover",
        "anchor": "center",
        "opacity": 0.88,
        "blur_px": 1.5,
        "appearance": "dark",
        "enabled": true
      },
      {
        "source": "layers/branch_tr.svg",
        "fit": "corner",
        "anchor": "top_right",
        "opacity": 0.80,
        "blur_px": 0.0,
        "width_px": 360,
        "height_px": 270,
        "appearance": "all",
        "enabled": true
      }
    ]
  }
}
```

### Supported Color Formats & Semantic Slots
- Hex strings: `#RGB`, `#RRGGBB`, or `#RRGGBBAA` (alpha last).
- Full slot list: `bg`, `chrome`, `stage`, `surface_subtle`, `panel`, `card`, `card_hover`, `bubble`, `btn`, `btn_hover`, `selected`, `border`, `border_subtle`, `specular`, `shadow_ink`, `scrim`, `text`, `dim`, `faint`, `accent`, `accent_hover`, `accent_soft`, `accent_bg`, `on_accent`, `ok`, `warn`, `bad`, `warn_bg`, `code_bg`, `code_fg`, `selection_wash`, `syn_keyword`, `syn_string`, `syn_number`, `syn_function`, `syn_type`, `syn_comment`.

### `BackgroundLayer` Fields
- `source`: relative path inside the theme directory (`.svg`, `.png`, `.jpg`, `.webp`). **Never** use absolute paths or `..` traversal (rejected by `resolve_safe_asset_path`).
- `fit`: `"cover"` | `"contain"` | `"corner"`.
- `anchor`: `"center"` | `"top_left"` | `"top_right"` | `"bottom_left"` | `"bottom_right"` | `"top"` | `"bottom"` (used by `corner`).
- `width_px` / `height_px`: pixel box size for `corner` layers (defaults to `320 × 240`).
- `opacity`: `0.0..=1.0`, multiplied by the user's global `background_opacity`.
- `blur_px`: `0.0..=40.0`, pre-blurred offscreen and cached by `(theme_id, source, blur_bucket)`.
- `appearance`: `"all"` | `"light"` | `"dark"`.
- `default_scrim`: `0.25..=1.0` — controls `stage.a` on the message canvas so the background shows through cleanly while protecting text contrast.

## 3. Visual Craft & Readability Rules

1. **Center-safe composition**: Keep the middle 55–65% of `cover` scenes calm and low-contrast (soft ambient wash), placing focal illustrations (fireplace, window, botanicals, architecture) near the left/right edges and corners so conversation text stays effortless to read.
2. **Match blur & scrim to artwork type**:
   - Crisp vector / painterly scenes: `default_blur_px: 0.0–3.0`, `layer.blur_px: 0.0–2.0`, `default_scrim: 0.65–0.76`.
   - Busy photographs: `default_blur_px: 8.0–16.0`, `default_scrim: 0.78–0.88`.
3. **Separate Light & Dark art**: Never reuse white-only particles on light parchment or dark-only washes on dark backgrounds. Provide dedicated `appearance: "light"` and `appearance: "dark"` layers with matched luminance.
4. **`resvg` SVG compatibility**: Always set explicit `viewBox`, `width`, and `height`. Use standard SVG paths, shapes, `<linearGradient>`, and `<radialGradient>`. Avoid `<filter>` (blur is already handled offscreen by `backdrop.rs`), CSS animations, external `<image>` URLs, and `<text>` with unbundled fonts.
5. **Contrast check**: Keep `text` vs `stage` contrast ≥ 4.5:1 in both Light and Dark modes, and keep `accent` restrained (no neon/oversaturated chrome).
