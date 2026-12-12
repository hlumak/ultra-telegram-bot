//! What a message holds, placed and drawn inside its bubble: words, or a
//! picture with what is written over and under it.

use cosmic_text::{Color, Weight};
use tiny_skia::{
    ColorU8, FilterQuality, IntSize, Paint, Path, PathBuilder, Pattern, Pixmap, Rect, SpreadMode,
    Transform,
};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use super::{
    Block, Content, Image, LINE_WIDTH, LONGEST_TEXT, Pen, TAG_HEIGHT, TAG_PAD_X, TAG_SIZE,
    TEXT_SIZE, WHITE, fill, plain, rounded, shortened,
};

/// A picture is drawn no wider than a line of text and no narrower than this.
const PICTURE_MAX: f32 = LINE_WIDTH;
const PICTURE_MIN: f32 = 120.0;
/// However long and narrow a picture is, it is drawn at least this high and
/// at most this many times as high as it is wide; the rest is cut off.
const PICTURE_LOWEST: f32 = 40.0;
const PICTURE_TALLEST: f32 = 1.25;
const PICTURE_CORNER: f32 = 10.0;
/// Between a picture and the caption under it.
const CAPTION_GAP: f32 = 6.0;
/// How far the badge stands from the corner of its picture.
const BADGE_INSET: f32 = 6.0;
const BADGE: Color = Color::rgba(0x00, 0x00, 0x00, 0x99);
/// The play button in the middle of a video, from its middle to its edge.
const PLAY: f32 = 22.0;
/// A video message is a circle this far across.
const ROUND: f32 = 200.0;
/// A sticker is drawn in a square of this side, and never larger than it is.
const STICKER: f32 = 180.0;
/// A picture wider or higher than this is not worth the memory it takes.
const LARGEST_PICTURE: u32 = 2560;

/// The content of one message, placed: how it is drawn and the room it takes
/// inside the padding of its bubble.
pub(super) struct Placed<'a> {
    kind: Kind<'a>,
    pub(super) width: f32,
    pub(super) height: f32,
    /// Drawn as it is, with no bubble behind it and no padding around it.
    pub(super) bare: bool,
}

enum Kind<'a> {
    Text(Block),
    Picture {
        pixels: &'a Pixmap,
        /// The room the picture itself takes.
        width: f32,
        height: f32,
        plays: bool,
        badge: Option<Block>,
        caption: Option<Block>,
    },
    Round {
        pixels: &'a Pixmap,
        badge: Option<Block>,
    },
    Sticker(&'a Pixmap),
}

impl<'a> Placed<'a> {
    /// Places `content` at a `scale`. `image` is the picture of the content,
    /// if it has one that could be read.
    pub(super) fn new(
        pen: &mut Pen,
        content: &Content,
        image: Option<&'a Pixmap>,
        scale: f32,
    ) -> Self {
        match (content, image) {
            (Content::Text(text), _) => Self::text(pen, text, scale),
            (
                Content::Picture {
                    plays,
                    badge,
                    caption,
                    ..
                },
                Some(pixels),
            ) => Self::picture(pen, pixels, *plays, badge.as_deref(), caption, scale),
            // A picture that cannot be shown gives way to words.
            (Content::Picture { image, caption, .. }, None) => {
                let words = if caption.trim().is_empty() {
                    &image.label
                } else {
                    caption
                };
                Self::text(pen, words, scale)
            }
            (Content::Round { badge, .. }, Some(pixels)) => {
                let side = ROUND * scale;
                Self {
                    kind: Kind::Round {
                        pixels,
                        badge: badge.as_deref().map(|badge| small(pen, badge, scale)),
                    },
                    width: side,
                    height: side,
                    bare: true,
                }
            }
            (Content::Sticker { .. }, Some(pixels)) => {
                let (own_width, own_height) = extent(pixels);
                let fitted = (STICKER / own_width.max(own_height)).min(1.0) * scale;
                Self {
                    kind: Kind::Sticker(pixels),
                    width: own_width * fitted,
                    height: own_height * fitted,
                    bare: true,
                }
            }
            (Content::Round { image, .. } | Content::Sticker { image }, None) => {
                Self::text(pen, &image.label, scale)
            }
            (Content::Voice { duration, .. }, _) => Self::text(pen, duration, scale),
            (Content::Card { title, .. }, _) => Self::text(pen, title, scale),
            (Content::Poll { question, .. }, _) => Self::text(pen, question, scale),
        }
    }

    fn text(pen: &mut Pen, text: &str, scale: f32) -> Self {
        let block = words(pen, text, scale);
        Self {
            width: block.width,
            height: block.height,
            kind: Kind::Text(block),
            bare: false,
        }
    }

    fn picture(
        pen: &mut Pen,
        pixels: &'a Pixmap,
        plays: bool,
        badge: Option<&str>,
        caption: &str,
        scale: f32,
    ) -> Self {
        let (own_width, own_height) = extent(pixels);
        let width = own_width.clamp(PICTURE_MIN, PICTURE_MAX);
        let height =
            (width * own_height / own_width).clamp(PICTURE_LOWEST, PICTURE_TALLEST * width);
        let (width, height) = (width * scale, height * scale);

        let badge = badge.map(|badge| small(pen, badge, scale));
        let caption = Some(caption)
            .filter(|caption| !caption.trim().is_empty())
            .map(|caption| words(pen, caption, scale));
        let (caption_width, caption_height) = caption.as_ref().map_or((0.0, 0.0), |caption| {
            (caption.width, caption.height + CAPTION_GAP * scale)
        });
        Self {
            width: width.max(caption_width),
            height: height + caption_height,
            bare: false,
            kind: Kind::Picture {
                pixels,
                width,
                height,
                plays,
                badge,
                caption,
            },
        }
    }

    /// Draws the content with its top left corner at `(left, top)`.
    pub(super) fn draw(
        &mut self,
        pen: &mut Pen,
        canvas: &mut Pixmap,
        left: f32,
        top: f32,
        scale: f32,
    ) {
        let (whole_width, whole_height) = (self.width, self.height);
        match &mut self.kind {
            Kind::Text(block) => pen.write(canvas, block, left, top, WHITE),
            Kind::Round { pixels, badge } => {
                let radius = whole_width / 2.0;
                if let Some(circle) = PathBuilder::from_circle(left + radius, top + radius, radius)
                {
                    cover(
                        canvas,
                        pixels,
                        &circle,
                        left,
                        top,
                        whole_width,
                        whole_height,
                    );
                }
                if let Some(badge) = badge {
                    let inset = BADGE_INSET * scale;
                    let above = top + whole_height - inset - TAG_HEIGHT * scale;
                    draw_badge(pen, canvas, badge, left + inset, above, scale);
                }
            }
            Kind::Sticker(pixels) => {
                let frame = Rect::from_xywh(left, top, whole_width, whole_height)
                    .map(PathBuilder::from_rect);
                if let Some(frame) = frame {
                    cover(canvas, pixels, &frame, left, top, whole_width, whole_height);
                }
            }
            Kind::Picture {
                pixels,
                width,
                height,
                plays,
                badge,
                caption,
            } => {
                let (width, height) = (*width, *height);
                if let Some(frame) = rounded(left, top, width, height, PICTURE_CORNER * scale) {
                    cover(canvas, pixels, &frame, left, top, width, height);
                }
                if *plays {
                    let radius = (PLAY * scale).min(height / 2.0);
                    let (x, y) = (left + width / 2.0, top + height / 2.0);
                    draw_play(canvas, x, y, radius, BADGE);
                }
                if let Some(badge) = badge {
                    let inset = BADGE_INSET * scale;
                    draw_badge(pen, canvas, badge, left + inset, top + inset, scale);
                }
                if let Some(caption) = caption {
                    let under = top + height + CAPTION_GAP * scale;
                    pen.write(canvas, caption, left, under, WHITE);
                }
            }
        }
    }
}

/// The words of a message, laid out as its text is.
fn words(pen: &mut Pen, text: &str, scale: f32) -> Block {
    pen.block(
        &shortened(text, LONGEST_TEXT),
        (TEXT_SIZE.0 * scale, TEXT_SIZE.1 * scale),
        Weight::NORMAL,
        LINE_WIDTH * scale,
    )
}

/// A few words in small letters, as on a badge.
fn small(pen: &mut Pen, text: &str, scale: f32) -> Block {
    pen.block(
        text,
        (TAG_SIZE.0 * scale, TAG_SIZE.1 * scale),
        Weight::SEMIBOLD,
        LINE_WIDTH * scale,
    )
}

/// Writes `badge` on a dark pill whose top left corner is at `(left, top)`.
fn draw_badge(
    pen: &mut Pen,
    canvas: &mut Pixmap,
    badge: &mut Block,
    left: f32,
    top: f32,
    scale: f32,
) {
    let (width, height) = (badge.width + 2.0 * TAG_PAD_X * scale, TAG_HEIGHT * scale);
    if let Some(pill) = rounded(left, top, width, height, height / 2.0) {
        fill(canvas, &pill, &plain(BADGE));
    }
    let above = (height - badge.height) / 2.0;
    pen.write(canvas, badge, left + TAG_PAD_X * scale, top + above, WHITE);
}

/// A play button around `(x, y)`: a circle of the `back` color with a white
/// triangle that points right.
fn draw_play(canvas: &mut Pixmap, x: f32, y: f32, radius: f32, back: Color) {
    if let Some(circle) = PathBuilder::from_circle(x, y, radius) {
        fill(canvas, &circle, &plain(back));
    }
    // A triangle looks centered when it stands a little to the right.
    let mut triangle = PathBuilder::new();
    triangle.move_to(x - radius * 0.3, y - radius * 0.45);
    triangle.line_to(x + radius * 0.5, y);
    triangle.line_to(x - radius * 0.3, y + radius * 0.45);
    triangle.close();
    if let Some(triangle) = triangle.finish() {
        fill(canvas, &triangle, &plain(WHITE));
    }
}

/// Fills `shape` with `pixels` so that they cover the box of `width` by
/// `height` at `(left, top)`: what does not fit is cut off evenly on both sides.
fn cover(
    canvas: &mut Pixmap,
    pixels: &Pixmap,
    shape: &Path,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
) {
    let (own_width, own_height) = extent(pixels);
    let factor = (width / own_width).max(height / own_height);
    let transform = Transform::from_scale(factor, factor).post_translate(
        left + (width - own_width * factor) / 2.0,
        top + (height - own_height * factor) / 2.0,
    );
    let paint = Paint {
        shader: Pattern::new(
            pixels.as_ref(),
            SpreadMode::Pad,
            FilterQuality::Bilinear,
            1.0,
            transform,
        ),
        anti_alias: true,
        ..Paint::default()
    };
    fill(canvas, shape, &paint);
}

/// The width and the height of a picture.
fn extent(pixels: &Pixmap) -> (f32, f32) {
    #[expect(
        clippy::cast_precision_loss,
        reason = "a picture is at most a few thousand pixels across"
    )]
    let extent = (pixels.width() as f32, pixels.height() as f32);
    extent
}

/// The picture of a message, ready to draw. `None` if it is empty, is neither
/// a WebP nor a JPEG, or is far too large.
pub(super) fn decode(image: &Image) -> Option<Pixmap> {
    let Some((colors, width, height)) = decode_webp(&image.bytes, LARGEST_PICTURE) else {
        return decode_photo(&image.bytes).map(|(picture, _, _)| picture);
    };
    let mut picture = Pixmap::new(width, height)?;
    for (pixel, color) in picture
        .pixels_mut()
        .iter_mut()
        .zip(colors.as_chunks::<4>().0)
    {
        let [red, green, blue, alpha] = *color;
        *pixel = ColorU8::from_rgba(red, green, blue, alpha).premultiply();
    }
    Some(picture)
}

/// The picture in a JPEG, with its width and height. `None` if it is not one
/// or is far too large.
pub(super) fn decode_photo(jpeg: &[u8]) -> Option<(Pixmap, u16, u16)> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    decoder.decode_headers().ok()?;
    let info = decoder.info()?;
    if u32::from(info.width) > LARGEST_PICTURE || u32::from(info.height) > LARGEST_PICTURE {
        return None;
    }
    let colors = decoder.decode().ok()?;
    let size = IntSize::from_wh(u32::from(info.width), u32::from(info.height))?;
    // A JPEG has no transparency, so its colors are already what a pixmap holds.
    Some((Pixmap::from_vec(colors, size)?, info.width, info.height))
}

/// The pixels of a WebP as red, green, blue and opacity, with its width and
/// height. `None` if it is not one, or is wider or higher than `largest`.
pub(super) fn decode_webp(webp: &[u8], largest: u32) -> Option<(Vec<u8>, u32, u32)> {
    let mut decoder = image_webp::WebPDecoder::new(std::io::Cursor::new(webp)).ok()?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || width > largest || height > largest {
        return None;
    }
    let mut colors = vec![0; decoder.output_buffer_size()?];
    decoder.read_image(&mut colors).ok()?;
    if !decoder.has_alpha() {
        colors = colors
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[red, green, blue]| [red, green, blue, u8::MAX])
            .collect();
    }
    Some((colors, width, height))
}
