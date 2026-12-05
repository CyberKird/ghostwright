<!-- ghostwright skill reference -->
# Rebuild loop, targets and Ghidra

## The loop

1. Study: measure the original (see the playbook for its kind). Write the brief with `core_brief_write`.
2. Plan with `core_plan_update`: what to build, in which stack, what counts as close enough.
3. Build. A coding agent can do it through `rebuild_start` (then `rebuild_status`, `rebuild_activity_show`;
   questions come back through `rebuild_questions_list`, answer them with the person); or you build by hand.
4. Check with the comparison tool for the kind (`rebuild_check` runs the kind's own checks).
5. Read the gaps, fix the largest first, check again. Stop at the measured goal or when two rounds
   in a row do not improve the score; then report the best result and what is left.

Clean room is the default: only what a visitor could see is used (screenshots, visible text, measured
layout). Deep mode reads inside the original (code, files, page source); only with the person's OK.
Do not copy logos, photos or text unless the person confirms they own them or have permission.

## Websites

`web_site_open` (a private browser, no logins) then `web_site_capture` with `widths` of about 390,
768 and 1440: it writes screenshots, rendered HTML, design tokens (fonts, colours, radii, shadows,
spacing), the widths where the CSS changes layout, per-width layout, landmarks, assets, links and
form outlines. Close with `web_site_close`. Pages behind a login show their signed-out state unless the person signs in.
Compare a build with `web_pixels_compare` or `rebuild_check`.

## Games

`game_archives_list` finds what a game is packed in (Unity, Unreal pak and IoStore, Godot pck).
Export with the matching `game_*_export` tools and inspect the pictures and models you take out with
the `image_*` and `assets_model_*` tools. A game rebuild in Unity, Unreal or Godot is checked by the game's own self-test when it has one.

## Programs

`core_target_triage` first: format, architecture, toolchain hints, stripped or not, next steps.
The built-in lifter gives register-level pseudo-C (`rax`, `goto label_`) and is fast. With Ghidra in
Deep mode the same tool ids (`native_function_pseudocode`, `native_functions_decompile`) return
Ghidra's pseudo-C, which is far more readable. Both list about the same functions.

Ghidra setup: `engines_list` shows whether it is found and from where. It is found through the
folder set in settings (`settings_set` key `engines.ghidra.install_dir`), the engine store,
the `GHIDRA_INSTALL_DIR` variable, PATH or standard folders. Ghidra needs Java 21 or newer
(`engines.ghidra.java_home`). Turn Deep mode on only with the person's OK (`settings_set deep_mode true`
or `--deep`). The first call analyses the whole program once (about 3 minutes for a 64 KB program, much
longer for big ones) and the result is cached by the program's sha256, so later calls take seconds.
`engines_analysis_stop` stops a running analysis.

Do not claim runtime behaviour from static evidence. For two versions of one app, open both and use
the application toolset's comparison tools.
