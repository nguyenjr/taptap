# TapTap Brand Guidelines

## Identity
- **Product Name:** TapTap
- **Tagline:** Spring-driven animated cartoon cursor overlay for Windows.
- **Logo / Mark:** TapTap cartoon glove icon (generated from `src/hand_art.rs` via `build.rs` / `hand_markup`).
- **Aesthetic:** Bold comic ink (`#000000` outlines) paired with a clean Windows desktop look.

## Color Palette
```css
:root {
  --brand-primary: #4f9ac9;
  --brand-secondary: #e2465d;
  --brand-deep: #22506d;
  --brand-soft: #e9cbb9;
  --brand-background: #e8f2f8;
}
```

### Usage
- **Backgrounds:** `--brand-background` (`#e8f2f8`) for light/clean desktop surfaces; `--brand-deep` (`#22506d`) for high-contrast title cards or dark sections.
- **Primary Accent:** `--brand-primary` (`#4f9ac9`) for UI highlights, callouts, and key badges.
- **Secondary Accent:** `--brand-secondary` (`#e2465d`) for comic impact bursts, combo heat accents, and active indicators.
- **Warm Neutral / Soft Accent:** `--brand-soft` (`#e9cbb9`) for secondary cards and warm contrast.
- **Ink & Hand Art:** `#000000` bold comic outlines; `#FFFFFF` Classic glove; `#C19A6B` Gingerbread hand with `#FFFFFF` icing and `#FF4136` / `#2ECC40` / `#0074D9` gumdrops (defined in `src/hand_art.rs`).

## Typography & Motion
- **Headings / Callouts:** Bold, punchy geometric or comic-friendly sans-serif with crisp `#000000` ink framing or drop shadows.
- **Code / Hotkeys:** Clean monospace (`Consolas` / `Cascadia Mono` / system mono) styled as keycaps (e.g., `Ctrl + Shift + M`).
- **Motion Feel:** Springy, snappy, playful — damped overshoot (`back.out`) and crisp beat-synced bounces matching TapTap's spring physics.
