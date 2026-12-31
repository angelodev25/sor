# Settings UI (Ajustes)

Objective: add an Ajustes section exposing internal app variables, persisted in `~/.config/sor/eq.json`. Phase 1: scroll FPS. Phase 2: EQ filter frequencies.
Branch: main · Delivery: ask-on-risk · Runner: none (user compiles on VM; no `cargo check` locally).

## Specs

- S1 — Settings view + scroll FPS: `SettingsView` shown at `current-view == 3` in narrow and wide layouts; `scroll-fps` range 4..=60 (default 15, chosen by user) wired to both `LibraryView` instances via `Math.round(AppWindow.settings-scroll-fps)`; persisted as `scroll_fps` in `eq.json` (version 2, clamped) with the existing 500 ms debounce, loaded and applied at startup.
- S2 — EQ filter frequencies (pending): expose HPF 20, crossover 180/3500, low resonance 65, low shelf 180, mid body 300, mid presence 2200, high shelf 4500 vs 5000 (unify), high air 9000 Hz; rebuild biquads on change, validate range + Nyquist before `Hertz::from_hz`.
- S3 — Extras (pending): user picks from the suggested variables list.

## Tasks

- T1 [S1] route: inline; user hand-wrote config.rs and main.rs blocks — code complete, pending user VM compile/run verification (no local cargo check)
- T2 [S2] route: inline — pending
- T3 [S3] — pending

## Log

- L1: "listo, ahora lo que quiero es pllanear la proxima feature grande, la seccion de configuracion en la ui, quiero añadir ahi todos las variables internas, primero la variable de los fotogramas por segundo, luego variables de las frecuencias de cada filtro del eq, y despues veo que mas se me ocurre, tambien dame sugerencias. Un punto de esto es que quiero copiar/hacer parte del codigo a mano, ya que el proyecto en si nacio para yo aprender rust y hasta ahora llevo poco aprendido, por tanto en plan quierop que incluyas que seccion del codigo copiare a mano en la cual me daras la explicacion de cada cosa para entender que estoy haciendo, especialmente partes del ownership y los mut de rust que es lo mas confuso."
- L2 (2026-12-29): user said "empecemos" after plan approved; codegraph indexed by user.
- L3 (2026-12-29): Slint side done for T1 (slider.slint extraction, settings.slint SettingsView, app_window wiring, library scroll-fps bindings). Rust hand-written blocks: config.rs then main.rs.
- L4 (2026-12-29): User set scroll_fps default to 15; aligned Slint/Library/AppWindow defaults to 15; config Default version set to 2. User hand-wrote config.rs and main.rs blocks. Review fixed `get_settings_scroll_fps` typo -> `set_settings_scroll_fps` and added missing semicolons in on_settings_changed block. AGENTS.md/README.md updated. Pending: user compiles/runs on VM; Phase 2 (EQ filter frequencies) not started.
