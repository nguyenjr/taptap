# TapTap

TapTap replaces the Windows pointer with an animated hand. This glossary names the user-visible concepts the app and its documentation use.

## Language

**Overlay State**:
The current combination of Active, Presentation Mode, Hand Style, Hand Size, Tap Effect, Impact Intensity, Click Sound, Volume and Global Hotkeys that governs how the Overlay behaves.
_Avoid_: AppState, runtime state, settings snapshot

**Global Hotkeys**:
The keyboard combinations that control the Overlay, editable in the Settings window and saved with the Overlay State.
_Avoid_: shortcuts, keybindings, bindings

**Overlay**:
A transparent, click-through layer that shows the Hand above other applications.
_Avoid_: Window, canvas, layer

**Hand**:
The cartoon glove that stands in for the System Cursor.
_Avoid_: Glove, pointer, avatar

**System Cursor**:
The pointer provided by Windows that the Overlay replaces.
_Avoid_: Native cursor, OS cursor, real cursor

**Active**:
The state where the Overlay shows the Hand and the System Cursor is hidden.
_Avoid_: Enabled, on, running

**Presentation Mode**:
The state where left and right mouse clicks are suppressed while the Hand keeps animating and playing sounds, so you can point at things without activating them. Middle-click, the back/forward buttons, and scrolling still work. Applies only while Active.
_Avoid_: Click-blocking mode, pointing mode

**Tap**:
The Hand's animated strike in response to a click.
_Avoid_: Click, strike, hit, poke

**Combo Heat**:
The buildup from rapid Taps that makes the Hand's animation and sound more intense.
_Avoid_: Heat, combo meter, streak

**Impact**:
The visual drawn around the fingertip during a Tap, shaped by the Tap Effect.
_Avoid_: Burst, effect, ray

**Tap Effect**:
The selectable style of Impact drawn during a Tap.
_Avoid_: Effect, particle, theme

**Impact Intensity**:
How prominent the Impact visual is during a Tap: Off, Low, Medium (default), or High.
_Avoid_: Effect strength, burst level, opacity

**Comic**:
The default Tap Effect: cartoon rays and shockwave arcs.
_Avoid_: Rays, burst

**Winter**:
A Tap Effect that draws outlined snowflakes and a frost ring instead of rays.
_Avoid_: Snow, snowflake effect

**Confetti**:
A Tap Effect that scatters tumbling rectangles, triangles, and curved ribbons with a gentle gravity drop.
_Avoid_: Streamers, party popper

**Sakura**:
A Tap Effect that drifts outlined cherry-blossom petals gently downward with a sway.
_Avoid_: Petals, cherry blossom

**Ripple**:
A Tap Effect that expands concentric inked rings with small splash droplets.
_Avoid_: Waves, water rings

**Click Sound**:
The sound played when the Hand Taps.
_Avoid_: Audio preset, sound effect

**Hand Style**:
The appearance variant of the Hand — Classic, Gingerbread, Kitsune, Ceramic, or Foam Finger.
_Avoid_: Skin, theme, costume

**Gingerbread Hand**:
A cookie-coloured Hand with white icing piping, icing-dot knuckles, and an icing-squiggle cuff.
_Avoid_: Cookie hand, holiday hand

**Kitsune**:
A russet-orange fox-paw Hand with dark-brown dipped fingertips, a cream jagged wrist tuft, and a dark cuff.
_Avoid_: Fox hand, fox paw

**Ceramic**:
A sleek robotic Hand with inset white and slate ceramic plates over a dark inner frame, a glowing aqua fingertip cap, and a segmented wrist collar.
_Avoid_: Robot hand, mech hand

**Foam Finger**:
A stadium-red `#1` foam-hand variant with crisp white inner outlines, a tucked thumb, and stacked curled fingers.
_Avoid_: Sports hand, number one hand

**Hand Size**:
How large the Hand appears, expressed as a percentage of its default size.
_Avoid_: Scale, zoom

**Jingle Bell**:
A bright, two-strike bell sound, available as a Click Sound.
_Avoid_: Chime, sleigh bell, ring

**Volume**:
How loud a Click Sound plays, from silent to full.
_Avoid_: Level, gain

**Windows Theme**:
The OS-selected visual appearance (Light, Dark, or High Contrast) that TapTap's Settings window and Presentation Mode status window follow.
_Avoid_: Skin, Hand Style
