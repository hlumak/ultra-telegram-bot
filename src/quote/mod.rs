//! Draws messages as a quote sticker: for each author a round photo, and
//! next to it a bubble with the name and what was said. The name is followed
//! by what Telegram shows after it: the emoji status of the author and the
//! tag they carry in the group.
//!
//! Everything is laid out in units of its own, as if the sticker were about
//! 400 wide, and then drawn at the scale that makes its longer side 512
//! pixels, which is what Telegram asks of a sticker.

mod content;

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use cosmic_text::{
    Attrs, Buffer, Color, Fallback, Family, FontSystem, Metrics, Shaping, SwashCache, Weight,
    fontdb,
};
use tiny_skia::{
    ColorU8, FillRule, FilterQuality, Paint, Path, PathBuilder, Pattern, Pixmap,
    PremultipliedColorU8, Rect, SpreadMode, Transform,
};
use unicode_script::Script;

use self::content::{Placed, decode_photo, decode_webp};
use crate::texts;

/// The fonts travel inside the program: a server has none worth counting on.
static REGULAR: &[u8] = include_bytes!("../../assets/fonts/NotoSans-Regular.ttf");
static SEMIBOLD: &[u8] = include_bytes!("../../assets/fonts/NotoSans-SemiBold.ttf");
static EMOJI: &[u8] = include_bytes!("../../assets/fonts/Twemoji.Mozilla.ttf");
const TEXT_FONT: &str = "Noto Sans";
const EMOJI_FONT: &str = "Twemoji Mozilla";

/// The longer side of a sticker, in pixels.
const SIDE: f32 = 512.0;
/// A quote narrower than this is not stretched to the full width: three
/// letters across the whole sticker would shout.
const MIN_WIDTH: f32 = 220.0;
/// The diameter of the photo.
const PHOTO: f32 = 36.0;
/// Between the photo and the bubbles.
const GAP: f32 = 8.0;
/// Between two bubbles.
const BETWEEN: f32 = 4.0;
/// Between the edge of a bubble and what is written in it.
const PAD_X: f32 = 12.0;
const PAD_Y: f32 = 8.0;
const CORNER: f32 = 16.0;
/// The widest a line of text gets before it wraps.
const LINE_WIDTH: f32 = 340.0;
/// Font size and line height.
const NAME_SIZE: (f32, f32) = (14.5, 19.0);
const TEXT_SIZE: (f32, f32) = (16.0, 21.0);
const INITIAL_SIZE: (f32, f32) = (16.0, 21.0);
const TAG_SIZE: (f32, f32) = (11.0, 14.0);
/// The side of the emoji status: as tall as the letters of the name.
const STATUS: f32 = 16.0;
/// Between the name and the emoji status, and between those and the tag.
const STATUS_GAP: f32 = 4.0;
const TAG_GAP: f32 = 6.0;
/// The tag stands on a pill of this height, this far from its ends.
const TAG_HEIGHT: f32 = 16.0;
const TAG_PAD_X: f32 = 6.0;
/// How much of the author's color the pill under a tag takes, out of 255.
const TAG_BACKING: u8 = 0x38;
/// However long the row gets, the name keeps this share of a line.
const NAME_SHARE: f32 = 0.4;
/// Longer texts are cut: shrunk to fit a sticker, nobody could read them.
const LONGEST_TEXT: usize = 900;
const LONGEST_NAME: usize = 32;
/// Telegram's own limit on a tag.
const LONGEST_TAG: usize = 16;
/// An emoji is a hundred pixels across; a picture far larger is not one.
const LARGEST_STATUS: u32 = 1024;
/// A profile photo is far smaller than this, even its largest size.
const LARGEST_PHOTO: u32 = 1280;

const BUBBLE: Color = Color::rgb(0x24, 0x2B, 0x3A);
const WHITE: Color = Color::rgb(0xFF, 0xFF, 0xFF);
/// The colors Telegram gives to names, picked by the author's id.
const NAME_COLORS: [Color; 7] = [
    Color::rgb(0xFF, 0x51, 0x6A),
    Color::rgb(0xFF, 0x88, 0x5E),
    Color::rgb(0xD6, 0x69, 0xED),
    Color::rgb(0x54, 0xCB, 0x68),
    Color::rgb(0x28, 0xC9, 0xB7),
    Color::rgb(0x2A, 0x9E, 0xF1),
    Color::rgb(0xFF, 0x72, 0x9F),
];

/// Who said it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Author {
    /// Tells authors apart and picks the color of the name.
    pub id: i64,
    pub name: String,
    /// The profile photo, as the JPEG Telegram keeps. Without one, or with one
    /// that cannot be read, the circle holds the first letter of the name.
    pub photo: Option<Arc<[u8]>>,
    /// The tag of the author in the group, or their title as an admin.
    pub tag: Option<String>,
    /// The emoji the author set as their status.
    pub status: Option<Status>,
}

/// An emoji status, as the picture Telegram keeps for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// A WebP, or the JPEG preview of an animated emoji. One that cannot be
    /// read is left out.
    pub image: Arc<[u8]>,
    /// Whether the emoji is a silhouette that takes the color of the text
    /// around it, here the color of the name.
    pub tinted: bool,
}

impl Author {
    fn color(&self) -> Color {
        let index = usize::try_from(self.id.rem_euclid(7)).unwrap_or_default();
        NAME_COLORS[index]
    }
}

/// One message of a quote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quote {
    pub author: Author,
    pub content: Content,
}

/// A picture as Telegram keeps it, a JPEG or a WebP, and the words that
/// stand in for it when it is empty or cannot be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub bytes: Arc<[u8]>,
    pub label: String,
}

/// What a message holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    Text(String),
    /// A photo, or the preview of a video or a GIF. One that `plays` has a
    /// play button in the middle. The `badge` is written over its corner; the
    /// `caption` may be empty.
    Picture {
        image: Image,
        plays: bool,
        badge: Option<String>,
        caption: String,
    },
    /// A video message: its preview in a circle, with no bubble behind it.
    Round {
        image: Image,
        badge: Option<String>,
    },
    /// A sticker, with no bubble behind it.
    Sticker {
        image: Image,
    },
    /// A voice message. The bars are 0 to 31 high, however many there are;
    /// without any, the bars are all low. The `caption` may be empty.
    Voice {
        waveform: Vec<u8>,
        duration: String,
        caption: String,
    },
    /// An icon, a line next to it and a smaller line under that, which may
    /// be empty, as the `caption` under them all may.
    Card {
        icon: Icon,
        title: String,
        detail: String,
        caption: String,
    },
    Poll {
        question: String,
        options: Vec<String>,
    },
}

/// The drawing on a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Audio,
    File,
    Place,
    Contact,
    Other,
}

impl Content {
    /// The content with `bytes` as its picture, if it is drawn from one.
    #[must_use]
    pub fn with_image(mut self, bytes: Arc<[u8]>) -> Self {
        match &mut self {
            Self::Picture { image, .. } | Self::Round { image, .. } | Self::Sticker { image } => {
                image.bytes = bytes;
            }
            Self::Text(_) | Self::Voice { .. } | Self::Card { .. } | Self::Poll { .. } => {}
        }
        self
    }

    /// The picture the content is drawn from, if it is drawn from one.
    fn image(&self) -> Option<&Image> {
        match self {
            Self::Picture { image, .. } | Self::Round { image, .. } | Self::Sticker { image } => {
                Some(image)
            }
            Self::Text(_) | Self::Voice { .. } | Self::Card { .. } | Self::Poll { .. } => None,
        }
    }
}

/// Which of the sizes Telegram keeps a picture in to draw it from, given
/// their `widths`: the first that is wide enough for a bubble, or else the
/// widest. `None` if there are none.
pub fn fitting(widths: &[u32]) -> Option<usize> {
    /// A bubble is 340 units wide, and a unit is up to a pixel and a half.
    const ENOUGH: u32 = 512;
    widths
        .iter()
        .position(|width| *width >= ENOUGH)
        .or_else(|| {
            let widest = widths.iter().max()?;
            widths.iter().position(|width| width == widest)
        })
}

/// A length of time as a player shows it: "0:07", "12:34", "1:02:03".
pub fn clock(seconds: u32) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// The size of a file in the unit that fits it: "512 Б", "1,4 КБ", "20 МБ".
pub fn size(bytes: u64) -> String {
    let unit = (1..texts::UNITS.len())
        .rev()
        .find(|unit| bytes >> (10 * unit) > 0)
        .unwrap_or(0);
    let name = texts::UNITS[unit];
    if unit == 0 {
        return format!("{bytes} {name}");
    }
    // Counted in tenths, so that no fraction is needed.
    let one = 1_u128 << (10 * unit);
    let tenths = (u128::from(bytes) * 10 + one / 2) / one;
    if tenths < 100 {
        format!("{},{} {name}", tenths / 10, tenths % 10)
    } else {
        format!("{} {name}", (tenths + 5) / 10)
    }
}

/// A picture ready to be sent as a sticker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sticker {
    pub webp: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Draws `quotes` one under another, in the order given.
pub fn render(quotes: &[Quote]) -> Result<Sticker> {
    ensure!(!quotes.is_empty(), "there is nothing to quote");
    let mut pen = Pen::new();
    let statuses: Vec<Option<Pixmap>> = quotes
        .iter()
        .map(|quote| decode_status(&quote.author))
        .collect();
    let images: Vec<Option<Pixmap>> = quotes
        .iter()
        .map(|quote| content::decode(&quote.content))
        .collect();

    // Laid out twice: once to learn how large the quote is, and once more at
    // the scale that brings it to the size of a sticker.
    let natural = Layout::new(&mut pen, quotes, &statuses, &images, 1.0);
    let scale = SIDE / natural.width.max(MIN_WIDTH).max(natural.height);
    let mut layout = Layout::new(&mut pen, quotes, &statuses, &images, scale);

    let (width, height) = if natural.width.max(MIN_WIDTH) >= natural.height {
        (SIDE, layout.height.min(SIDE))
    } else {
        (layout.width.min(SIDE), SIDE)
    };
    let (width, height) = (whole(width), whole(height));
    let mut canvas = Pixmap::new(width, height).context("the sticker has no size")?;
    layout.draw(&mut pen, &mut canvas);

    let colors: Vec<u8> = canvas
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect();
    let mut webp = Vec::new();
    image_webp::WebPEncoder::new(&mut webp)
        .encode(&colors, width, height, image_webp::ColorType::Rgba8)
        .context("cannot pack the sticker")?;

    Ok(Sticker {
        webp,
        width,
        height,
    })
}

/// What writes: the fonts and the letters already drawn once.
struct Pen {
    fonts: FontSystem,
    drawn: SwashCache,
}

impl Pen {
    fn new() -> Self {
        let mut faces = fontdb::Database::new();
        for font in [REGULAR, SEMIBOLD, EMOJI] {
            faces.load_font_source(fontdb::Source::Binary(Arc::new(font)));
        }
        Self {
            fonts: FontSystem::new_with_locale_and_db_and_fallback(
                "uk-UA".to_owned(),
                faces,
                EmojiFallback,
            ),
            drawn: SwashCache::new(),
        }
    }

    /// Lays `text` out in lines no wider than `line_width`.
    fn block(
        &mut self,
        text: &str,
        (size, line_height): (f32, f32),
        weight: Weight,
        line_width: f32,
    ) -> Block {
        let mut buffer = Buffer::new(&mut self.fonts, Metrics::new(size, line_height));
        buffer.set_size(Some(line_width), None);
        let attrs = Attrs::new().family(Family::Name(TEXT_FONT)).weight(weight);
        buffer.set_text(text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fonts, false);

        let (mut width, mut height) = (0.0_f32, 0.0);
        for line in buffer.layout_runs() {
            width = width.max(line.line_w);
            height = line.line_top + line.line_height;
        }
        Block {
            buffer,
            width,
            height,
        }
    }

    /// Writes `block` on `canvas` with its top left corner at `(left, top)`.
    fn write(&mut self, canvas: &mut Pixmap, block: &mut Block, left: f32, top: f32, color: Color) {
        let (left, top) = (nearest(left), nearest(top));
        block.buffer.draw(
            &mut self.fonts,
            &mut self.drawn,
            color,
            |x, y, width, height, color| {
                blend(canvas, left + x, top + y, width, height, color);
            },
        );
    }
}

/// Text laid out in lines, and the room it takes.
struct Block {
    buffer: Buffer,
    width: f32,
    height: f32,
}

/// The emoji font steps in for whatever the text font has no glyph for.
struct EmojiFallback;

impl Fallback for EmojiFallback {
    fn common_fallback(&self) -> &[&'static str] {
        &[EMOJI_FONT]
    }

    fn forbidden_fallback(&self) -> &[&'static str] {
        &[]
    }

    fn script_fallback(&self, _script: Script, _locale: &str) -> &[&'static str] {
        &[]
    }
}

/// One message, placed.
struct Bubble<'a> {
    author: &'a Author,
    /// The first of the author's messages in a row: it shows the photo and the name.
    leads: bool,
    name: Option<Block>,
    /// The emoji status and the tag, which follow the name on its first line.
    status: Option<&'a Pixmap>,
    tag: Option<Block>,
    content: Placed<'a>,
    top: f32,
    width: f32,
    /// What the name takes above a picture that has no bubble behind it,
    /// down to where the picture starts.
    name_room: f32,
    /// The width and the height of what is filled behind the message.
    backed: (f32, f32),
}

/// All the messages, placed one under another at a scale.
struct Layout<'a> {
    bubbles: Vec<Bubble<'a>>,
    scale: f32,
    width: f32,
    height: f32,
}

impl<'a> Layout<'a> {
    fn new(
        pen: &mut Pen,
        quotes: &'a [Quote],
        statuses: &'a [Option<Pixmap>],
        images: &'a [Option<Pixmap>],
        scale: f32,
    ) -> Self {
        let scaled = |(size, line_height): (f32, f32)| (size * scale, line_height * scale);
        let line_width = LINE_WIDTH * scale;
        let mut bubbles: Vec<Bubble> = Vec::with_capacity(quotes.len());
        let mut top = 0.0;

        for ((quote, status), image) in quotes.iter().zip(statuses).zip(images) {
            let author = &quote.author;
            let leads = bubbles
                .last()
                .is_none_or(|previous| previous.author != author);
            let name = shortened(&author.name, LONGEST_NAME);
            let named = leads && !name.is_empty();

            // What follows the name is measured first: the name gets the rest of the line.
            let status = status.as_ref().filter(|_| named);
            let tag = author.tag.as_deref().map(|tag| shortened(tag, LONGEST_TAG));
            let tag = tag
                .filter(|tag| named && !tag.is_empty())
                .map(|tag| pen.block(&tag, scaled(TAG_SIZE), Weight::SEMIBOLD, line_width));
            let after_name = status.map_or(0.0, |_| (STATUS_GAP + STATUS) * scale)
                + tag
                    .as_ref()
                    .map_or(0.0, |tag| tag.width + (TAG_GAP + 2.0 * TAG_PAD_X) * scale);
            let name_width = (line_width - after_name).max(line_width * NAME_SHARE);
            let name =
                named.then(|| pen.block(&name, scaled(NAME_SIZE), Weight::SEMIBOLD, name_width));
            let content = Placed::new(pen, &quote.content, image.as_ref(), author.color(), scale);

            let (name_width, name_height) = name
                .as_ref()
                .map_or((0.0, 0.0), |name| (name.width, name.height));
            let (width, height, name_room, backed) = if content.bare {
                // The name gets a bubble of its own, and the picture stands under it.
                let (name_box, name_room) = if name.is_some() {
                    let name_box = name_width + after_name + 2.0 * PAD_X * scale;
                    (name_box, name_height + (2.0 * PAD_Y + BETWEEN) * scale)
                } else {
                    (0.0, 0.0)
                };
                let width = name_box.max(content.width);
                let backed = (name_box, name_room - BETWEEN * scale);
                (width, name_room + content.height, name_room, backed)
            } else {
                let width = (name_width + after_name).max(content.width) + 2.0 * PAD_X * scale;
                // Never lower than the photo beside it.
                let height =
                    (name_height + content.height + 2.0 * PAD_Y * scale).max(PHOTO * scale);
                (width, height, 0.0, (width, height))
            };
            bubbles.push(Bubble {
                author,
                leads,
                name,
                status,
                tag,
                content,
                top,
                width,
                name_room,
                backed,
            });
            top += height + BETWEEN * scale;
        }

        let widest = bubbles
            .iter()
            .map(|bubble| bubble.width)
            .fold(0.0, f32::max);
        Self {
            bubbles,
            scale,
            width: (PHOTO + GAP) * scale + widest,
            height: top - BETWEEN * scale,
        }
    }

    fn draw(&mut self, pen: &mut Pen, canvas: &mut Pixmap) {
        let scale = self.scale;
        let left = (PHOTO + GAP) * scale;

        for bubble in &mut self.bubbles {
            if bubble.leads {
                draw_photo(pen, canvas, bubble.author, bubble.top, scale);
            }
            // A picture without a bubble leaves one to the name above it.
            let (backed_width, backed_height) = bubble.backed;
            if backed_width > 0.0
                && let Some(shape) = rounded(
                    left,
                    bubble.top,
                    backed_width,
                    backed_height,
                    CORNER * scale,
                )
            {
                fill(canvas, &shape, &plain(BUBBLE));
            }

            let mut top = bubble.top + PAD_Y * scale;
            if let Some(name) = &mut bubble.name {
                let color = bubble.author.color();
                pen.write(canvas, name, left + PAD_X * scale, top, color);

                // The status and the tag stand in the middle of the name's first line.
                let line = NAME_SIZE.1 * scale;
                let mut after = left + PAD_X * scale + name.width;
                if let Some(status) = bubble.status {
                    after += STATUS_GAP * scale;
                    let side = STATUS * scale;
                    draw_status(canvas, status, after, top + (line - side) / 2.0, side);
                    after += side;
                }
                if let Some(tag) = &mut bubble.tag {
                    after += TAG_GAP * scale;
                    let (width, height) = (tag.width + 2.0 * TAG_PAD_X * scale, TAG_HEIGHT * scale);
                    let pill_top = top + (line - height) / 2.0;
                    if let Some(pill) = rounded(after, pill_top, width, height, height / 2.0) {
                        let backing = Color::rgba(color.r(), color.g(), color.b(), TAG_BACKING);
                        fill(canvas, &pill, &plain(backing));
                    }
                    let above = (height - tag.height) / 2.0;
                    pen.write(
                        canvas,
                        tag,
                        after + TAG_PAD_X * scale,
                        pill_top + above,
                        color,
                    );
                }
                top += name.height;
            }
            if bubble.content.bare {
                let under = bubble.top + bubble.name_room;
                bubble.content.draw(pen, canvas, left, under, scale);
            } else {
                bubble
                    .content
                    .draw(pen, canvas, left + PAD_X * scale, top, scale);
            }
        }
    }
}

/// The photo of the author in a circle, or a circle of the author's color
/// with the first letter of the name.
fn draw_photo(pen: &mut Pen, canvas: &mut Pixmap, author: &Author, top: f32, scale: f32) {
    let diameter = PHOTO * scale;
    let radius = diameter / 2.0;
    let Some(circle) = PathBuilder::from_circle(radius, top + radius, radius) else {
        return;
    };

    if let Some(photo) = author
        .photo
        .as_deref()
        .and_then(|photo| decode_photo(photo, LARGEST_PHOTO))
    {
        // The picture is squeezed into the square the circle is inscribed in.
        let (width, height) = (f32::from(photo.1), f32::from(photo.2));
        let transform =
            Transform::from_scale(diameter / width, diameter / height).post_translate(0.0, top);
        let paint = Paint {
            shader: Pattern::new(
                photo.0.as_ref(),
                SpreadMode::Pad,
                FilterQuality::Bilinear,
                1.0,
                transform,
            ),
            anti_alias: true,
            ..Paint::default()
        };
        fill(canvas, &circle, &paint);
        return;
    }

    fill(canvas, &circle, &plain(author.color()));
    let initial: String = author
        .name
        .trim()
        .chars()
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .collect();
    let size = (INITIAL_SIZE.0 * scale, INITIAL_SIZE.1 * scale);
    let mut letter = pen.block(&initial, size, Weight::SEMIBOLD, diameter);
    let (left, above) = (radius - letter.width / 2.0, radius - letter.height / 2.0);
    pen.write(canvas, &mut letter, left, top + above, WHITE);
}

/// The emoji status of the author as a picture ready to draw; one that is
/// only a silhouette comes in the color of the name. `None` without a status
/// or when its picture cannot be read.
fn decode_status(author: &Author) -> Option<Pixmap> {
    let status = author.status.as_ref()?;
    let Some((colors, width, height)) = decode_webp(&status.image, LARGEST_STATUS) else {
        // An opaque preview has no silhouette to color.
        return decode_photo(&status.image, LARGEST_STATUS).map(|(picture, _, _)| picture);
    };

    let tint = author.color();
    let mut picture = Pixmap::new(width, height)?;
    for (pixel, color) in picture
        .pixels_mut()
        .iter_mut()
        .zip(colors.as_chunks::<4>().0)
    {
        let [red, green, blue, alpha] = *color;
        let color = if status.tinted {
            ColorU8::from_rgba(tint.r(), tint.g(), tint.b(), alpha)
        } else {
            ColorU8::from_rgba(red, green, blue, alpha)
        };
        *pixel = color.premultiply();
    }
    Some(picture)
}

/// Draws `status` in the square of `side` whose top left corner is at `(left, top)`.
fn draw_status(canvas: &mut Pixmap, status: &Pixmap, left: f32, top: f32, side: f32) {
    let Some(square) = Rect::from_xywh(left, top, side, side) else {
        return;
    };
    #[expect(
        clippy::cast_precision_loss,
        reason = "an emoji is at most a thousand pixels across"
    )]
    let (width, height) = (status.width() as f32, status.height() as f32);
    let transform = Transform::from_scale(side / width, side / height).post_translate(left, top);
    let paint = Paint {
        shader: Pattern::new(
            status.as_ref(),
            SpreadMode::Pad,
            FilterQuality::Bilinear,
            1.0,
            transform,
        ),
        anti_alias: true,
        ..Paint::default()
    };
    canvas.fill_rect(square, &paint, Transform::identity(), None);
}

/// A rectangle with corners rounded by `corner`, or by as much as fits.
fn rounded(left: f32, top: f32, width: f32, height: f32, corner: f32) -> Option<Path> {
    // How far from a corner the control points of a quarter circle stand.
    const ROUNDNESS: f32 = 0.447_715_25;
    let corner = corner.min(width / 2.0).min(height / 2.0);
    let (right, bottom) = (left + width, top + height);
    let inset = corner * ROUNDNESS;

    let mut path = PathBuilder::new();
    path.move_to(left + corner, top);
    path.line_to(right - corner, top);
    path.cubic_to(right - inset, top, right, top + inset, right, top + corner);
    path.line_to(right, bottom - corner);
    path.cubic_to(
        right,
        bottom - inset,
        right - inset,
        bottom,
        right - corner,
        bottom,
    );
    path.line_to(left + corner, bottom);
    path.cubic_to(
        left + inset,
        bottom,
        left,
        bottom - inset,
        left,
        bottom - corner,
    );
    path.line_to(left, top + corner);
    path.cubic_to(left, top + inset, left + inset, top, left + corner, top);
    path.close();
    path.finish()
}

fn plain(color: Color) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.r(), color.g(), color.b(), color.a());
    paint.anti_alias = true;
    paint
}

fn fill(canvas: &mut Pixmap, shape: &Path, paint: &Paint) {
    canvas.fill_path(shape, paint, FillRule::Winding, Transform::identity(), None);
}

/// Lays `color` over the rectangle of `canvas` that starts at `(left, top)`:
/// this is how letters arrive, a pixel or a row at a time.
fn blend(canvas: &mut Pixmap, left: i32, top: i32, width: u32, height: u32, color: Color) {
    let alpha = u32::from(color.a());
    if alpha == 0 {
        return;
    }
    let (canvas_width, canvas_height) = (canvas.width(), canvas.height());
    let stride = canvas_width as usize;
    let pixels = canvas.pixels_mut();

    // Colors in a pixmap are stored already multiplied by their opacity.
    let own = |channel: u8| (u32::from(channel) * alpha + 127) / 255;
    let (red, green, blue) = (own(color.r()), own(color.g()), own(color.b()));
    let over = |new: u32, old: u8| new + (u32::from(old) * (255 - alpha) + 127) / 255;
    let byte = |value: u32| u8::try_from(value).unwrap_or(u8::MAX);

    for y in (0..height).filter_map(|row| u32::try_from(top.checked_add_unsigned(row)?).ok()) {
        for x in
            (0..width).filter_map(|column| u32::try_from(left.checked_add_unsigned(column)?).ok())
        {
            if x >= canvas_width || y >= canvas_height {
                continue;
            }
            let pixel = &mut pixels[y as usize * stride + x as usize];
            let opacity = over(alpha, pixel.alpha()).min(255);
            let mixed = PremultipliedColorU8::from_rgba(
                byte(over(red, pixel.red()).min(opacity)),
                byte(over(green, pixel.green()).min(opacity)),
                byte(over(blue, pixel.blue()).min(opacity)),
                byte(opacity),
            );
            if let Some(mixed) = mixed {
                *pixel = mixed;
            }
        }
    }
}

/// `text` without the space around it, cut to `longest` characters.
fn shortened(text: &str, longest: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(longest) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_owned(),
    }
}

/// A length in whole pixels, at least one.
fn whole(length: f32) -> u32 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the length is clamped to the size of a sticker first"
    )]
    let pixels = length.ceil().clamp(1.0, SIDE) as u32;
    pixels
}

/// The pixel a coordinate falls on.
fn nearest(coordinate: f32) -> i32 {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "coordinates stay within a sticker"
    )]
    let pixel = coordinate.round() as i32;
    pixel
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        Author, Content, Icon, Image, Quote, Status, Sticker, clock, fitting, render, size,
    };

    const RED_PHOTO: &[u8] = include_bytes!("../fixtures/red.jpg");
    /// The color of the bubble, and the name colors of the authors 0, 2 and 5.
    const BUBBLE: [u8; 4] = [0x24, 0x2B, 0x3A, 0xFF];
    const RED: [u8; 4] = [0xFF, 0x51, 0x6A, 0xFF];
    const VIOLET: [u8; 4] = [0xD6, 0x69, 0xED, 0xFF];
    const BLUE: [u8; 4] = [0x2A, 0x9E, 0xF1, 0xFF];
    const WHITE: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];
    const GREEN: [u8; 4] = [0x00, 0xC8, 0x00, 0xFF];
    /// The color of what is said in passing: a duration, the size of a file.
    const MUTED: [u8; 4] = [0x9A, 0xA4, 0xB5, 0xFF];

    fn quote(id: i64, name: &str, text: &str) -> Quote {
        Quote {
            author: Author {
                id,
                name: name.to_owned(),
                photo: None,
                tag: None,
                status: None,
            },
            content: Content::Text(text.to_owned()),
        }
    }

    fn with_content(mut quote: Quote, content: Content) -> Quote {
        quote.content = content;
        quote
    }

    /// A picture of one `color` all over, as Telegram keeps a WebP.
    fn picture(width: u32, height: u32, color: [u8; 4]) -> Arc<[u8]> {
        let colors = color.repeat((width * height) as usize);
        let mut webp = Vec::new();
        image_webp::WebPEncoder::new(&mut webp)
            .encode(&colors, width, height, image_webp::ColorType::Rgba8)
            .unwrap();
        Arc::from(webp)
    }

    /// A photo Ann sent: `bytes` with a `badge` over it and a `caption` under it.
    fn photo(bytes: Arc<[u8]>, badge: Option<&str>, caption: &str) -> Quote {
        let content = Content::Picture {
            plays: false,
            image: Image {
                bytes,
                label: "🖼 Фото".to_owned(),
            },
            badge: badge.map(str::to_owned),
            caption: caption.to_owned(),
        };
        with_content(quote(1, "Ann", ""), content)
    }

    /// A video message Ann sent, with `bytes` as its preview.
    fn round(bytes: Arc<[u8]>) -> Quote {
        let content = Content::Round {
            image: Image {
                bytes,
                label: "📹 Відеоповідомлення".to_owned(),
            },
            badge: None,
        };
        with_content(quote(1, "Ann", ""), content)
    }

    /// A sticker Ann sent.
    fn sticker(bytes: Arc<[u8]>) -> Quote {
        let content = Content::Sticker {
            image: Image {
                bytes,
                label: "😀 Стікер".to_owned(),
            },
        };
        with_content(quote(1, "Ann", ""), content)
    }

    /// A voice message of the violet author, with these bars.
    fn voice(waveform: Vec<u8>) -> Quote {
        let content = Content::Voice {
            waveform,
            duration: "0:07".to_owned(),
            caption: String::new(),
        };
        with_content(quote(2, "Hlumak", ""), content)
    }

    fn card(icon: Icon, title: &str, detail: &str) -> Quote {
        let content = Content::Card {
            icon,
            title: title.to_owned(),
            detail: detail.to_owned(),
            caption: String::new(),
        };
        with_content(quote(2, "Hlumak", ""), content)
    }

    fn poll(question: &str, options: &[&str]) -> Quote {
        let content = Content::Poll {
            question: question.to_owned(),
            options: options.iter().map(|option| (*option).to_owned()).collect(),
        };
        with_content(quote(2, "Hlumak", ""), content)
    }

    /// The pixel at a point given in the units the layout is designed in, of
    /// a sticker that is `across` such units on its longer side.
    fn pixel_of(sticker: &Sticker, across: f32, x: f32, y: f32) -> [u8; 4] {
        let scale = 512.0 / across;
        #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (x, y) = ((x * scale) as usize, (y * scale) as usize);
        pixels(sticker)[y * sticker.width as usize + x]
    }

    /// The first row of the sticker that holds a pixel of this `color`.
    fn first_row_of(sticker: &Sticker, color: [u8; 4]) -> Option<usize> {
        let pixels = pixels(sticker);
        let found = pixels.iter().position(|pixel| *pixel == color)?;
        Some(found / sticker.width as usize)
    }

    /// The last row of the sticker that holds a pixel of this `color`.
    fn last_row_of(sticker: &Sticker, color: [u8; 4]) -> Option<usize> {
        let pixels = pixels(sticker);
        let found = pixels.iter().rposition(|pixel| *pixel == color)?;
        Some(found / sticker.width as usize)
    }

    fn with_photo(mut quote: Quote, photo: &[u8]) -> Quote {
        quote.author.photo = Some(Arc::from(photo));
        quote
    }

    fn with_tag(mut quote: Quote, tag: &str) -> Quote {
        quote.author.tag = Some(tag.to_owned());
        quote
    }

    fn with_status(mut quote: Quote, image: &[u8], tinted: bool) -> Quote {
        quote.author.status = Some(Status {
            image: Arc::from(image),
            tinted,
        });
        quote
    }

    /// An emoji of one `color` all over, as Telegram keeps it.
    fn emoji(color: [u8; 4]) -> Vec<u8> {
        let colors = color.repeat(100 * 100);
        let mut webp = Vec::new();
        image_webp::WebPEncoder::new(&mut webp)
            .encode(&colors, 100, 100, image_webp::ColorType::Rgba8)
            .unwrap();
        webp
    }

    /// How many pixels of the sticker have exactly this `color`.
    fn count(sticker: &Sticker, color: [u8; 4]) -> usize {
        let pixels = pixels(sticker);
        pixels.iter().filter(|pixel| **pixel == color).count()
    }

    /// The pixels of a sticker, each as red, green, blue and opacity.
    fn pixels(sticker: &Sticker) -> Vec<[u8; 4]> {
        let mut decoder =
            image_webp::WebPDecoder::new(std::io::Cursor::new(&sticker.webp)).unwrap();
        assert_eq!(decoder.dimensions(), (sticker.width, sticker.height));
        assert!(decoder.has_alpha());
        let mut bytes = vec![0; decoder.output_buffer_size().unwrap()];
        decoder.read_image(&mut bytes).unwrap();
        bytes.as_chunks::<4>().0.to_vec()
    }

    /// The pixel of a short quote at a point given in the units the layout is
    /// designed in: such a quote is 220 units wide, the photo takes the first
    /// 36 of them, and the bubble starts at 44.
    fn pixel_at(sticker: &Sticker, x: f32, y: f32) -> [u8; 4] {
        let scale = 512.0 / 220.0;
        #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (x, y) = ((x * scale) as usize, (y * scale) as usize);
        pixels(sticker)[y * sticker.width as usize + x]
    }

    #[test]
    fn a_short_quote_is_a_sticker_512_wide() {
        let sticker = render(&[quote(2, "Hlumak", "ок")]).unwrap();

        assert_eq!(sticker.width, 512);
        assert!(sticker.height <= 512, "{}", sticker.height);
        assert!(sticker.webp.len() <= 512 * 1024, "{}", sticker.webp.len());
        assert_eq!(&sticker.webp[..4], b"RIFF");
        assert_eq!(&sticker.webp[8..12], b"WEBP");
    }

    #[test]
    fn a_bubble_stands_next_to_a_circle_on_a_clear_background() {
        let sticker = render(&[quote(2, "Hlumak", "ок")]).unwrap();

        assert_eq!(pixel_at(&sticker, 0.5, 0.5)[3], 0, "outside the circle");
        assert_eq!(pixel_at(&sticker, 5.0, 18.0), VIOLET, "inside the circle");
        assert_eq!(pixel_at(&sticker, 40.0, 18.0)[3], 0, "between the two");
        assert_eq!(pixel_at(&sticker, 49.0, 25.0), BUBBLE, "inside the bubble");
        assert_eq!(pixel_at(&sticker, 215.0, 25.0)[3], 0, "past the bubble");
    }

    #[test]
    fn each_author_has_a_color_of_their_own() {
        let circle = |id| pixel_at(&render(&[quote(id, "Hlumak", "ок")]).unwrap(), 5.0, 18.0);
        assert_eq!(circle(0), RED);
        assert_eq!(circle(5), BLUE);
        assert_eq!(circle(7), RED, "the colors go round");
        assert_eq!(circle(-5), VIOLET, "a negative id has a color too");
    }

    #[test]
    fn the_name_is_written_in_the_color_of_the_author_and_the_text_in_white() {
        let sticker = render(&[quote(5, "Hlumak", "Привіт, світе")]).unwrap();
        let pixels = pixels(&sticker);
        let width = sticker.width as usize;
        // To the right of the circle, where only the bubble is.
        let in_bubble = |color| {
            pixels
                .iter()
                .enumerate()
                .filter(|(index, pixel)| index % width > 110 && **pixel == color)
                .count()
        };

        assert!(in_bubble(BLUE) > 20, "the name: {}", in_bubble(BLUE));
        assert!(in_bubble(WHITE) > 20, "the text: {}", in_bubble(WHITE));
    }

    #[test]
    fn the_photo_of_the_author_fills_the_circle() {
        let sticker = render(&[with_photo(quote(2, "Hlumak", "ок"), RED_PHOTO)]).unwrap();

        for (x, y) in [(18.0, 18.0), (5.0, 18.0), (18.0, 31.0)] {
            let [red, green, blue, alpha] = pixel_at(&sticker, x, y);
            assert!(
                red > 230 && green < 30 && blue < 30 && alpha == 255,
                "({x}, {y}) is {red} {green} {blue} {alpha}"
            );
        }
        assert_eq!(pixel_at(&sticker, 0.5, 0.5)[3], 0, "the photo is cut round");
    }

    #[test]
    fn a_photo_that_cannot_be_read_gives_way_to_the_colored_circle() {
        let sticker = render(&[with_photo(quote(2, "Hlumak", "ок"), b"not a photo")]).unwrap();
        assert_eq!(pixel_at(&sticker, 5.0, 18.0), VIOLET);
    }

    #[test]
    fn the_circle_without_a_photo_holds_the_first_letter() {
        let sticker = render(&[quote(2, "Hlumak", "ок")]).unwrap();
        let pixels = pixels(&sticker);
        let width = sticker.width as usize;
        let white_in_circle = pixels
            .iter()
            .enumerate()
            .filter(|(index, pixel)| index % width < 84 && **pixel == WHITE)
            .count();
        assert!(white_in_circle > 20, "{white_in_circle}");
    }

    #[test]
    fn emoji_are_drawn_in_color() {
        let sticker = render(&[quote(2, "Hlumak", "😀")]).unwrap();
        // The yellow of a smiling face, give or take what blending costs.
        let yellow = pixels(&sticker)
            .iter()
            .filter(|[red, green, blue, _]| *red > 240 && (190..215).contains(green) && *blue < 90)
            .count();
        assert!(yellow > 300, "{yellow}");
    }

    #[test]
    fn messages_of_one_author_in_a_row_share_the_name() {
        let same = render(&[quote(1, "Ann", "раз"), quote(1, "Ann", "два")]).unwrap();
        let different = render(&[quote(1, "Ann", "раз"), quote(2, "Bob", "два")]).unwrap();
        let alone = render(&[quote(1, "Ann", "раз")]).unwrap();

        assert!(
            alone.height < same.height,
            "two messages are taller than one"
        );
        assert!(same.height < different.height, "a second name takes a line");
    }

    #[test]
    fn a_long_quote_is_512_tall_and_narrower() {
        let text = "Дуже довге повідомлення, яке займає багато рядків. ".repeat(18);
        let sticker = render(&[quote(2, "Hlumak", &text)]).unwrap();

        assert_eq!(sticker.height, 512);
        assert!(sticker.width < 512, "{}", sticker.width);
        assert!(sticker.webp.len() <= 512 * 1024, "{}", sticker.webp.len());
    }

    #[test]
    fn an_endless_message_is_cut_so_that_it_stays_readable() {
        let endless = render(&[quote(2, "Hlumak", &"слово ".repeat(5000))]).unwrap();
        assert_eq!(endless.height, 512);
        assert!(endless.width > 300, "{}", endless.width);
    }

    #[test]
    fn the_emoji_status_follows_the_name() {
        let plain = render(&[quote(0, "Ann", "Hello there, everyone")]).unwrap();
        let quote = with_status(
            quote(0, "Ann", "Hello there, everyone"),
            &emoji(GREEN),
            false,
        );
        let sticker = render(&[quote]).unwrap();

        assert_eq!(count(&plain, GREEN), 0);
        // Sixteen units a side, at the scale of a short quote: about 37 pixels.
        let drawn = count(&sticker, GREEN);
        assert!((1000..1500).contains(&drawn), "{drawn}");
        // On the name's line, right after the name.
        assert_eq!(pixel_at(&sticker, 44.0 + 12.0 + 40.0, 8.0 + 9.5), GREEN);
        assert_eq!(pixel_at(&sticker, 44.0 + 12.0 + 40.0, 8.0 + 30.0), BUBBLE);
    }

    #[test]
    fn a_silhouette_status_takes_the_color_of_the_name() {
        let black = emoji([0, 0, 0, 0xFF]);
        let own = render(&[with_status(quote(0, "Ann", "Hello there"), &black, false)]).unwrap();
        let tinted = render(&[with_status(quote(0, "Ann", "Hello there"), &black, true)]).unwrap();
        let plain = render(&[quote(0, "Ann", "Hello there")]).unwrap();

        assert!(count(&own, [0, 0, 0, 0xFF]) > 1000);
        assert_eq!(count(&tinted, [0, 0, 0, 0xFF]), 0);
        assert!(count(&tinted, RED) > count(&plain, RED) + 1000);
    }

    #[test]
    fn a_status_that_cannot_be_read_is_left_out() {
        let plain = render(&[quote(0, "Ann", "Hello there")]).unwrap();
        let broken = with_status(quote(0, "Ann", "Hello there"), b"not a picture", false);

        assert_eq!(render(&[broken]).unwrap(), plain);
    }

    #[test]
    fn the_tag_follows_the_name_on_a_pill_in_the_color_of_the_author() {
        let plain = render(&[quote(0, "Ann", "Hello there, everyone")]).unwrap();
        let tagged = with_tag(quote(0, "Ann", "Hello there, everyone"), "boss");
        let sticker = render(&[tagged]).unwrap();

        // The letters of the tag are in the color of the name, further right.
        assert!(count(&sticker, RED) > count(&plain, RED));
        // The pill is the bubble with some of that color over it.
        let pill = pixel_at(&sticker, 93.5, 17.5);
        assert_ne!(pill, BUBBLE);
        assert_ne!(pill, RED);
        assert!(pill[0] > BUBBLE[0] && pill[0] < RED[0], "{pill:?}");
        assert_eq!(pixel_at(&plain, 93.5, 17.5), BUBBLE);
    }

    #[test]
    fn a_long_name_with_a_status_and_a_tag_still_fits_the_sticker() {
        let name = "Надзвичайно Довге Імʼя Людини";
        let text = "ліміт на ці кілька годин вичерпано";
        let full = with_status(
            with_tag(quote(2, name, text), "найдовший тег у"),
            &emoji(GREEN),
            false,
        );
        let sticker = render(&[full]).unwrap();

        assert_eq!(sticker.width, 512);
        assert!(count(&sticker, GREEN) > 0);
        // Nothing is cut off at the right edge: no letter reaches the last column.
        let pixels = pixels(&sticker);
        let last_column = pixels.iter().skip(511).step_by(512);
        assert!(
            last_column
                .clone()
                .all(|pixel| pixel[3] < 0xFF || *pixel == BUBBLE)
        );
    }

    #[test]
    fn an_empty_tag_and_extras_without_a_name_are_not_drawn() {
        let plain = render(&[quote(0, "Ann", "Hello there")]).unwrap();
        let blank = with_tag(quote(0, "Ann", "Hello there"), "  ");
        assert_eq!(render(&[blank]).unwrap(), plain);

        let nameless = render(&[quote(0, "", "Hello there")]).unwrap();
        let extras = with_status(
            with_tag(quote(0, "", "Hello there"), "boss"),
            &emoji(GREEN),
            false,
        );
        assert_eq!(render(&[extras]).unwrap(), nameless);
    }

    #[test]
    fn a_photo_is_painted_inside_the_bubble() {
        let shown = render(&[photo(picture(300, 200, GREEN), None, "")]).unwrap();

        assert!(count(&shown, GREEN) > 20_000, "{}", count(&shown, GREEN));
        assert!(count(&shown, BUBBLE) > 1_000, "the bubble frames it");
    }

    #[test]
    fn a_jpeg_photo_is_painted_too() {
        let shown = render(&[photo(Arc::from(RED_PHOTO), None, "")]).unwrap();

        let red = pixels(&shown)
            .iter()
            .filter(|[red, green, blue, alpha]| {
                *red > 230 && *green < 30 && *blue < 30 && *alpha == 255
            })
            .count();
        assert!(red > 20_000, "{red}");
    }

    #[test]
    fn the_caption_stands_under_the_photo() {
        let bare = render(&[photo(picture(340, 200, GREEN), None, "")]).unwrap();
        let captioned = render(&[photo(picture(340, 200, GREEN), None, "мій кіт")]).unwrap();

        assert!(captioned.height > bare.height);
        let (green, white) = (
            last_row_of(&captioned, GREEN).unwrap(),
            last_row_of(&captioned, WHITE).unwrap(),
        );
        assert!(
            white > green,
            "the caption ends at {white}, the photo at {green}"
        );
    }

    #[test]
    fn the_badge_darkens_a_corner_of_the_picture() {
        let bare = render(&[photo(picture(340, 200, GREEN), None, "")]).unwrap();
        let badged = render(&[photo(picture(340, 200, GREEN), Some("0:12"), "")]).unwrap();

        assert_eq!((badged.width, badged.height), (bare.width, bare.height));
        assert!(count(&badged, GREEN) + 500 < count(&bare, GREEN));
        assert!(
            count(&badged, WHITE) > count(&bare, WHITE),
            "the badge is written in white"
        );
    }

    #[test]
    fn a_video_has_a_play_button_in_the_middle_of_its_preview() {
        let middle = |plays: bool| {
            let mut quote = photo(picture(340, 200, GREEN), None, "");
            if let Content::Picture { plays: marked, .. } = &mut quote.content {
                *marked = plays;
            }
            let shown = render(&[quote]).unwrap();
            let pixels = pixels(&shown);
            let green: Vec<usize> = (0..pixels.len())
                .filter(|at| pixels[*at] == GREEN)
                .collect();
            // The middle of the picture, from the rows and the columns it takes.
            let width = shown.width as usize;
            let (first, last) = (green[0], green[green.len() - 1]);
            let row = (first / width).midpoint(last / width);
            let columns = green.iter().map(|at| at % width);
            let column = columns
                .clone()
                .min()
                .unwrap()
                .midpoint(columns.max().unwrap());
            pixels[row * width + column + 1]
        };

        assert_eq!(middle(false), GREEN);
        assert_eq!(middle(true), WHITE, "the triangle");
    }

    #[test]
    fn a_picture_that_cannot_be_read_gives_way_to_its_label() {
        let label = render(&[quote(1, "Ann", "🖼 Фото")]).unwrap();
        let caption = render(&[quote(1, "Ann", "мій кіт")]).unwrap();

        assert_eq!(
            render(&[photo(Arc::from(&b"junk"[..]), None, "")]).unwrap(),
            label
        );
        assert_eq!(
            render(&[photo(Arc::from(&b"junk"[..]), Some("GIF"), "мій кіт")]).unwrap(),
            caption
        );
    }

    #[test]
    fn an_empty_picture_gives_way_to_its_label() {
        let label = render(&[quote(1, "Ann", "🖼 Фото")]).unwrap();
        assert_eq!(
            render(&[photo(Arc::from(&b""[..]), None, "")]).unwrap(),
            label
        );
    }

    #[test]
    fn pictures_of_any_shape_fit_the_sticker() {
        for (width, height) in [(20, 2000), (2000, 20), (1, 1), (4000, 4000)] {
            let bytes = picture(width, height, GREEN);
            let ten: Vec<Quote> = (0..10)
                .map(|turn| {
                    let mut quote = photo(Arc::clone(&bytes), Some("GIF"), "підпис");
                    quote.author.id = turn % 2;
                    quote
                })
                .collect();

            let shown = render(&ten).unwrap();
            assert!(
                shown.width <= 512 && shown.height <= 512,
                "{width}×{height} gave {}×{}",
                shown.width,
                shown.height
            );
        }
    }

    #[test]
    fn a_picture_is_drawn_from_the_first_size_that_is_wide_enough() {
        assert_eq!(fitting(&[90, 320, 800, 1280]), Some(2));
        assert_eq!(fitting(&[90, 320]), Some(1));
        assert_eq!(fitting(&[90, 160]), Some(1));
        assert_eq!(fitting(&[160, 90]), Some(0));
        assert_eq!(fitting(&[]), None);
    }

    #[test]
    fn seconds_are_written_as_a_clock() {
        assert_eq!(clock(7), "0:07");
        assert_eq!(clock(754), "12:34");
        assert_eq!(clock(3723), "1:02:03");
    }

    #[test]
    fn a_size_is_written_in_the_unit_that_fits() {
        assert_eq!(size(0), "0 Б");
        assert_eq!(size(512), "512 Б");
        assert_eq!(size(1434), "1,4 КБ");
        assert_eq!(size(20 * 1024 * 1024), "20 МБ");
        assert_eq!(size(1_288_490_189), "1,2 ГБ");
    }

    #[test]
    fn a_video_message_is_a_circle_with_no_bubble_behind_it() {
        // The name takes 35 units and a gap of 4 follows; the circle is 200
        // across and starts 44 from the left, which makes the sticker 244 wide.
        let shown = render(&[round(picture(240, 240, GREEN))]).unwrap();

        assert_eq!(shown.width, 512);
        assert_eq!(pixel_of(&shown, 244.0, 144.0, 139.0), GREEN, "the middle");
        for (x, y) in [(46.0, 41.0), (242.0, 41.0), (46.0, 237.0), (242.0, 237.0)] {
            assert_eq!(
                pixel_of(&shown, 244.0, x, y)[3],
                0,
                "the corner at ({x}, {y})"
            );
        }
        let (name, circle) = (
            last_row_of(&shown, BUBBLE).unwrap(),
            first_row_of(&shown, GREEN).unwrap(),
        );
        assert!(
            name < circle,
            "the bubble of the name ends at {name}, above {circle}"
        );
    }

    #[test]
    fn a_video_message_without_a_name_has_no_bubble_at_all() {
        let mut nameless = round(picture(240, 240, GREEN));
        nameless.author.name = String::new();
        let shown = render(&[nameless]).unwrap();
        assert_eq!(count(&shown, BUBBLE), 0);
        assert!(count(&shown, GREEN) > 20_000);

        // The second message of an author goes without the name.
        let two = [
            round(picture(240, 240, GREEN)),
            round(picture(240, 240, GREEN)),
        ];
        let shown = render(&two).unwrap();
        let (name, circle) = (
            last_row_of(&shown, BUBBLE).unwrap(),
            first_row_of(&shown, GREEN).unwrap(),
        );
        assert!(name < circle, "the only bubble is that of the name");
    }

    #[test]
    fn a_sticker_is_painted_as_it_is() {
        // Clear on the left and green on the right.
        let colors: Vec<u8> = (0..512 * 512)
            .flat_map(|at| if at % 512 < 256 { [0; 4] } else { GREEN })
            .collect();
        let mut webp = Vec::new();
        image_webp::WebPEncoder::new(&mut webp)
            .encode(&colors, 512, 512, image_webp::ColorType::Rgba8)
            .unwrap();

        // The sticker is 180 across under the name: 224 units by 219.
        let shown = render(&[sticker(Arc::from(webp))]).unwrap();

        assert_eq!(pixel_of(&shown, 224.0, 44.0 + 45.0, 39.0 + 90.0)[3], 0);
        assert_eq!(pixel_of(&shown, 224.0, 44.0 + 135.0, 39.0 + 90.0), GREEN);
        let (name, drawing) = (
            last_row_of(&shown, BUBBLE).unwrap(),
            first_row_of(&shown, GREEN).unwrap(),
        );
        assert!(name < drawing, "no bubble behind the sticker");
    }

    #[test]
    fn a_small_sticker_is_not_blown_up() {
        let small = render(&[sticker(picture(40, 40, GREEN))]).unwrap();
        let large = render(&[sticker(picture(200, 200, GREEN))]).unwrap();

        assert!(count(&small, GREEN) > 1_000);
        assert!(count(&small, GREEN) * 4 < count(&large, GREEN));
    }

    #[test]
    fn a_video_message_or_a_sticker_that_cannot_be_read_gives_way_to_its_label() {
        let junk = || Arc::from(&b"junk"[..]);
        assert_eq!(
            render(&[round(junk())]).unwrap(),
            render(&[quote(1, "Ann", "📹 Відеоповідомлення")]).unwrap()
        );
        assert_eq!(
            render(&[sticker(junk())]).unwrap(),
            render(&[quote(1, "Ann", "😀 Стікер")]).unwrap()
        );
    }

    #[test]
    fn a_voice_message_is_a_play_button_and_bars_in_the_color_of_the_author() {
        let quiet = render(&[voice(vec![0; 40])]).unwrap();
        let loud = render(&[voice(vec![31; 40])]).unwrap();
        let unknown = render(&[voice(Vec::new())]).unwrap();

        assert!(count(&loud, VIOLET) > count(&quiet, VIOLET) + 500);
        assert_eq!(unknown, quiet, "no bars are low bars");
        assert!(count(&loud, MUTED) > 20, "the duration");

        // Without a name the only white is the triangle of the button, and
        // what it stands on is the color of the author.
        let mut nameless = voice(vec![0; 40]);
        nameless.author.name = String::new();
        let shown = render(&[nameless]).unwrap();
        let pixels = pixels(&shown);
        let white: Vec<usize> = (0..pixels.len())
            .filter(|at| pixels[*at] == WHITE)
            .collect();
        assert!(white.len() > 20, "{}", white.len());
        let mut beside = white[white.len() / 2];
        while pixels[beside] == WHITE {
            beside -= 1;
        }
        assert_eq!(pixels[beside - 3], VIOLET);
    }

    #[test]
    fn a_voice_message_keeps_its_loud_moments_however_many_bars_it_has() {
        let mut peak = vec![0; 100];
        peak[57] = 31;
        let (peaked, quiet) = (
            render(&[voice(peak)]).unwrap(),
            render(&[voice(vec![0; 100])]).unwrap(),
        );
        assert!(count(&peaked, VIOLET) > count(&quiet, VIOLET));

        let few = render(&[voice(vec![31; 3])]).unwrap();
        assert_eq!(few, render(&[voice(vec![31; 40])]).unwrap());
    }

    #[test]
    fn a_card_shows_an_icon_and_two_lines() {
        let full = render(&[card(Icon::File, "звіт.pdf", "1,4 КБ")]).unwrap();
        let short = render(&[card(Icon::File, "звіт.pdf", "")]).unwrap();

        assert!(count(&full, MUTED) > 20, "the detail");
        assert_eq!(count(&short, MUTED), 0);
        assert!(full.height >= short.height);
        assert!(count(&full, VIOLET) > 2_000, "the circle of the icon");
    }

    #[test]
    fn the_caption_of_a_file_or_a_voice_message_stands_under_it() {
        let captioned = |mut quote: Quote| {
            match &mut quote.content {
                Content::Card { caption, .. } | Content::Voice { caption, .. } => {
                    *caption = "підпишіть до п'ятниці".to_owned();
                }
                _ => unreachable!(),
            }
            quote
        };
        for bare in [
            card(Icon::File, "договір.pdf", "1,4 КБ"),
            voice(vec![9; 40]),
        ] {
            let (without, with) = (
                render(std::slice::from_ref(&bare)).unwrap(),
                render(&[captioned(bare)]).unwrap(),
            );
            assert!(count(&with, WHITE) > count(&without, WHITE) + 100);
            let (words, drawing) = (
                last_row_of(&with, WHITE).unwrap(),
                last_row_of(&with, VIOLET).unwrap(),
            );
            assert!(
                words > drawing,
                "the caption ends at {words}, under {drawing}"
            );
        }
    }

    #[test]
    fn a_sticker_far_larger_than_stickers_are_is_not_decoded() {
        assert_eq!(
            render(&[sticker(picture(600, 600, GREEN))]).unwrap(),
            render(&[quote(1, "Ann", "😀 Стікер")]).unwrap()
        );
    }

    #[test]
    fn each_icon_is_a_drawing_of_its_own() {
        let icons = [
            Icon::Audio,
            Icon::File,
            Icon::Place,
            Icon::Contact,
            Icon::Other,
        ];
        let drawn: Vec<Sticker> = icons
            .iter()
            .map(|icon| render(&[card(*icon, "назва", "")]).unwrap())
            .collect();

        for (one, first) in drawn.iter().enumerate() {
            for second in &drawn[one + 1..] {
                assert_ne!(first, second);
            }
        }
    }

    #[test]
    fn a_poll_lists_its_options_under_the_question() {
        let one = render(&[poll("Що їмо?", &["Борщ"])]).unwrap();
        let three = render(&[poll("Що їмо?", &["Борщ", "Вареники", "Сало"])]).unwrap();

        assert!(three.height > one.height);
        assert!(
            count(&three, MUTED) > count(&one, MUTED),
            "a ring before each"
        );
    }

    #[test]
    fn long_polls_and_long_file_names_still_fit_the_sticker() {
        let long = "щ".repeat(200);
        let poll = Content::Poll {
            question: long.clone(),
            options: vec!["ж".repeat(100); 12],
        };
        let card = Content::Card {
            icon: Icon::File,
            title: long.clone(),
            detail: long.clone(),
            caption: long,
        };
        for content in [poll, card] {
            let shown = render(&[with_content(quote(1, "Ann", ""), content)]).unwrap();
            assert!(shown.width <= 512 && shown.height <= 512);
        }
    }

    /// Writes a sticker with a message of every kind to the file named by
    /// `QUOTE_SAMPLE`, to look at: `QUOTE_SAMPLE=sample.webp cargo test sample -- --ignored`.
    #[test]
    #[ignore = "draws a sticker for a person to look at"]
    fn a_sample_of_every_kind_is_written_to_look_at() {
        let path = std::env::var("QUOTE_SAMPLE").expect("QUOTE_SAMPLE is not set");
        let mut other = quote(5, "Богдан", "а це що таке?");
        other.author.tag = Some("бос".to_owned());
        let quotes = [
            quote(2, "Hlumak", "дивіться, що знайшов 😀"),
            with_content(
                quote(2, "Hlumak", ""),
                Content::Picture {
                    image: Image {
                        bytes: Arc::from(RED_PHOTO),
                        label: "🖼 Фото".to_owned(),
                    },
                    plays: true,
                    badge: Some("0:12".to_owned()),
                    caption: "ось воно".to_owned(),
                },
            ),
            other,
            round(Arc::from(RED_PHOTO)),
            with_content(
                quote(1, "Ann", ""),
                Content::Round {
                    image: Image {
                        bytes: Arc::from(RED_PHOTO),
                        label: String::new(),
                    },
                    badge: Some("0:07".to_owned()),
                },
            ),
            sticker(picture(300, 200, GREEN)),
            voice((0..64_u8).map(|bar| bar % 8 * 4 + bar % 3).collect()),
            card(Icon::Audio, "Океан Ельзи — Обійми", "3:44"),
            card(Icon::File, "звіт за грудень.pdf", "1,4 МБ"),
            card(Icon::Place, "Львівська опера", "проспект Свободи, 28"),
            card(Icon::Contact, "Тарас Шевченко", "+380 44 000 00 00"),
            card(Icon::Other, "Повідомлення", ""),
            poll("Що їмо?", &["Борщ", "Вареники", "Сало"]),
        ];
        std::fs::write(path, render(&quotes).unwrap().webp).unwrap();
    }

    #[test]
    fn there_is_no_sticker_without_messages() {
        assert!(render(&[]).is_err());
    }
}
