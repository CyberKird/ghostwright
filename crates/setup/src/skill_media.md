<!-- ghostwright skill reference -->
# Video, picture and 3D model playbooks

## Video (`video_*`)

Needs the external program rea-video on this computer (`engines_list` says if it is found). It runs
locally; nothing is sent anywhere except the small detection and OCR models rea-video downloads the
first time it needs them. You, the connected agent, do the judging step with your own eyes, so no API
key is involved.

1. `video_decompose` with `path` and `purpose`: `reference` for a video being studied, `rebuild` for a rebuilt
   one being checked. It returns the shots with time ranges and measured signals, the paths of the shot
   images you must look at, and the path of the answers template. Voice and music separation is slow; ask
   the user before turning it on for a long video. `speech` (local transcription) runs only when its model is already on disk.
2. Look at the shot images. For each shot decide: real footage, AI-generated, 3D render, 2D animation,
   screen recording, code-rendered or a held still; overlays (subtitles, stickers, picture-in-picture);
   whether it looks changed by AI. Give confidences as numbers from 0 to 1 (95 is rejected, 0.95 is right).
3. `video_review_apply` with `folder` and `answers` (inline JSON) or `answers_path`. It merges your
   judgement with the pixel statistics. When you and the pixels disagree, keep it as an open question
   instead of picking one.
4. `video_report_show` re-reads a finished folder, paged. `video_reports_compare` puts a reference and a rebuilt video side by side.

Traps: you cannot hear audio, so the voice and script come from subtitles (OCR) and the local
transcript only; say so. Sticker and text detectors give false positives on things inside the scene
(eyes, hair, posters, text on a monitor): mark those as scene, not overlay. Never put personal data
from a frame into notes.

## Pictures (`image_*`)

- `image_inspect`: format, size, colour type, alpha (and whether it is used), animation frames, DPI, ICC
  profile, EXIF summary (GPS is only reported as present, never read), perceptual hashes, sha256, health notes.
- `image_palette`: dominant colours with hex, share and a role guess (background, text, accent), plus
  contrast ratios between likely text and background pairs. Near-identical colours are merged.
- `image_regions`: content regions with boxes, a text-likelihood flag and columns. It is a heuristic;
  treat the text flag as a hint.
- `image_compare` `original` vs `rebuilt`: dimensions, hash distance, per-channel error, windowed
  similarity, the largest differing regions and a heatmap PNG written to the project's checks folder.
  The score is symmetric. Raise `threshold` (default 32) to ignore noise such as compression.
- Order for a design clone: `image_inspect` (size, alpha), `image_palette` (tokens), `image_regions`
  (layout), build, `image_compare`, fix the regions it lists, compare again.

## 3D models (`assets_model_inspect`, `assets_models_compare`)

These need Deep mode (a model's meshes and materials are the asset itself); a refusal says `clean_room`,
so ask the person before switching it on.

Reads .gltf (with embedded data), .glb, .obj (+ .mtl), .stl (ascii and binary) and .ply (ascii and
binary). `assets_model_inspect` returns vertices and triangles, bounds and size, a unit guess (a guess,
and it says so), meshes and nodes, materials, textures, UV sets, normals, skins, morph targets,
animations, extensions and an issues list (NaN, bad indices, degenerate triangles, non-manifold edges,
missing UVs, oversized textures). Results are summary-first; ask for `detail: complete` only when needed.

`assets_models_compare` `original` vs `rebuilt` compares counts, bounds after normalising scale,
material and texture sets and animation presence, and gives one similarity with its parts. It cannot
judge how the surface looks beyond that; read the limitations it lists and say so. Draco and meshopt
compressed geometry and sparse accessors are not decoded: only the declared numbers are reported.

To make a model, `assets_model_generate` (needs the person's own provider key) and then inspect the result the same way.
