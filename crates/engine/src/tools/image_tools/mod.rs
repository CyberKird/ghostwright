//! Image tools: inspect, measure and compare pictures (the `image` toolset).
//!
//! They let an agent study a picture with real measurements and judge a rebuilt picture against
//! the original. Every tool takes absolute paths to pictures (the person's own, a screenshot, a
//! build's picture) and never falls back to the open target, so they run in Clean room: they see
//! only what a viewer of the picture sees, plus the picture file's own header (see clean_room.rs).
//! Pictures are refused from their header when they're over [`common::MAX_PIXELS`], before any
//! pixel memory is reserved.

mod common;
mod compare;
mod inspect;
mod meta;
mod palette;
mod regions;
#[cfg(test)]
mod tests;

use super::native_common::spec;
use crate::tool::{Effects, Requires, ToolSpec, Toolset, schema_of};

/// The group these tools belong to.
pub const TOOLSET: Toolset = Toolset::Custom("image");

/// The tools of this group.
pub fn specs() -> Vec<ToolSpec> {
    vec![
        spec(
            "image_inspect",
            "Inspect a picture",
            "Read a PNG, APNG, JPEG, GIF or WebP picture: format, size, colour type and bit depth, whether it has an alpha channel and uses it, animation frames and their durations, stored DPI, the ICC profile's name, an EXIF summary (camera, dates, orientation; GPS only as present or not, its coordinates are never read), perceptual hashes (dHash and pHash, 64-bit hex), the exact SHA-256, and a health list (cut short, huge dimensions, an orientation tag viewers apply but the pixels don't, mostly one colour). Pictures over 64 megapixels are described from their header only. Pure computation.",
            "See what a picture file is and whether something is wrong with it.",
            TOOLSET,
            Effects::EVIDENCE | Effects::CARRIES_TARGET_CONTENT,
            Requires::Nothing,
            schema_of::<inspect::InspectParams>,
            inspect::image_inspect,
        ),
        spec(
            "image_palette",
            "A picture's colours",
            "Find a picture's main colours (median cut then k-means on a copy at most 160 px wide, deterministic): each colour's hex, its share of the picture and a guessed role (background, text, accent or surface, from area, how much of the picture's edge it holds and how thin its shapes are), the WCAG contrast ratio of every colour on the background, and the same as design tokens (color.background, color.text, ...). Roles are a heuristic. Pure computation.",
            "Get a picture's colours and contrast, ready to use in a rebuild.",
            TOOLSET,
            Effects::EVIDENCE,
            Requires::Nothing,
            schema_of::<palette::PaletteParams>,
            palette::image_palette,
        ),
        spec(
            "image_compare",
            "Compare a rebuilt picture with the original",
            "Measure how alike two pictures are (original and rebuilt): whether the sizes match and how they were brought to one size (different sizes are both resized to the smaller width and height, so the order doesn't matter), perceptual-hash distances, mean absolute error per channel, SSIM of luma over 8×8 windows, the share of pixels differing by more than a threshold, the boxes of the largest differing regions in both pictures' pixels, and one similarity from 0 to 1 with the parts and weights it came from. The result is the same with the two pictures swapped. Writes a heatmap PNG of the differences into the project's checks/images folder (outside a project, into heatmap_directory if given) and returns its path.",
            "See how close a rebuilt picture is to the original, and where it differs.",
            TOOLSET,
            Effects::EVIDENCE | Effects::WRITES_FILESYSTEM,
            Requires::Nothing,
            schema_of::<compare::CompareParams>,
            compare::image_compare,
        ),
        spec(
            "image_regions",
            "The layout of a screenshot or design",
            "Find the layout of a screenshot or design: regions of content that stand out from the background (nearby pieces merged), each with its box, mean colour, a text-likelihood score from stroke edges, box fill and line shape, and a place in reading order; then the columns, gutters, margins and shared left edges they follow. Every part is a heuristic from pixels: no text is read. Pure computation.",
            "See how a screen or design is laid out: its blocks, columns and margins.",
            TOOLSET,
            Effects::EVIDENCE,
            Requires::Nothing,
            schema_of::<regions::RegionsParams>,
            regions::image_regions,
        ),
    ]
}
