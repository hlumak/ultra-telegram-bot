//! What a message holds, placed and drawn inside its bubble: words, a
//! picture with what is written over and under it, a voice message, a card
//! with an icon, a poll.

use cosmic_text::{Color, Weight};
use tiny_skia::{
    ColorU8, FilterQuality, IntSize, Paint, Path, PathBuilder, Pattern, Pixmap, Rect, SpreadMode,
    Stroke, Transform,
};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use super::{
    Block, Content, Icon, Image, LINE_WIDTH, LONGEST_TEXT, NAME_SIZE, Pen, TAG_HEIGHT, TAG_PAD_X,
    TAG_SIZE, TEXT_SIZE, WHITE, fill, plain, rounded, shortened,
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
/// What is said in passing: a duration, the size of a file.
const MUTED: Color = Color::rgb(0x9A, 0xA4, 0xB5);
/// The play button of a voice message, across.
const VOICE_BUTTON: f32 = 32.0;
/// A voice message is drawn as this many bars, each this wide, this far
/// apart, and between this low and this high.
const BARS: usize = 32;
const BAR: f32 = 3.0;
const BAR_GAP: f32 = 2.0;
const BAR_LOWEST: f32 = 3.0;
const BAR_HIGHEST: f32 = 24.0;
/// The loudest a bar of a voice message is, as Telegram counts.
const LOUDEST: u8 = 31;
/// Between the parts of a voice message, and between an icon and its lines.
const PART_GAP: f32 = 8.0;
/// The circle an icon is drawn in, across, and the square the icon keeps to.
const ICON: f32 = 36.0;
const ICON_BOX: f32 = 18.0;
const LONGEST_LINE: usize = 40;
const LONGEST_QUESTION: usize = 200;
const LONGEST_OPTION: usize = 80;
const MOST_OPTIONS: usize = 10;
/// The ring before an option of a poll, across, and how thick it is drawn.
const RING: f32 = 12.0;
const RING_LINE: f32 = 1.5;
/// Between the question and the options of a poll, and between the options.
const OPTION_GAP: f32 = 6.0;
/// A picture wider or higher than this is not worth the memory it takes.
const LARGEST_PICTURE: u32 = 2560;
/// Telegram makes the pictures of photos and the previews itself, and keeps
/// them small. A sticker is whatever its sender made, and is never wider or
/// higher than this.
const LARGEST_STICKER: u32 = 512;

/// The content of one message, placed: how it is drawn and the room it takes
/// inside the padding of its bubble.
pub(super) struct Placed<'a> {
    kind: Kind<'a>,
    pub(super) width: f32,
    pub(super) height: f32,
    /// Drawn as it is, with no bubble behind it and no padding around it.
    pub(super) bare: bool,
    /// What is written under a voice message or a card.
    caption: Option<Block>,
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
    Voice(Voice),
    Card(Card),
    Poll(Poll),
}

/// A voice message: a play button, bars and how long it lasts.
struct Voice {
    /// How high each bar is, between 0 and 1.
    bars: [f32; BARS],
    duration: Block,
    color: Color,
}

/// An icon in a circle of the author's color, and one or two lines beside it.
struct Card {
    icon: Icon,
    title: Block,
    detail: Option<Block>,
    color: Color,
    height: f32,
}

/// A question and its options, each after a ring.
struct Poll {
    question: Block,
    options: Vec<Block>,
}

impl<'a> Placed<'a> {
    /// Places `content` at a `scale`. `image` is the picture of the content,
    /// if it has one that could be read, and `color` the color of its author.
    pub(super) fn new(
        pen: &mut Pen,
        content: &Content,
        image: Option<&'a Pixmap>,
        color: Color,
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
                    caption: None,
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
                    caption: None,
                }
            }
            (Content::Round { image, .. } | Content::Sticker { image }, None) => {
                Self::text(pen, &image.label, scale)
            }
            (
                Content::Voice {
                    waveform,
                    duration,
                    caption,
                },
                _,
            ) => {
                let (voice, width, height) = Voice::new(pen, waveform, duration, color, scale);
                Self::boxed(Kind::Voice(voice), width, height).over(pen, caption, scale)
            }
            (
                Content::Card {
                    icon,
                    title,
                    detail,
                    caption,
                },
                _,
            ) => {
                let (card, width) = Card::new(pen, *icon, title, detail, color, scale);
                let height = card.height;
                Self::boxed(Kind::Card(card), width, height).over(pen, caption, scale)
            }
            (Content::Poll { question, options }, _) => {
                let (poll, width, height) = Poll::new(pen, question, options, scale);
                Self::boxed(Kind::Poll(poll), width, height)
            }
        }
    }

    /// What stands inside the padding of a bubble.
    fn boxed(kind: Kind<'a>, width: f32, height: f32) -> Self {
        Self {
            kind,
            width,
            height,
            bare: false,
            caption: None,
        }
    }

    /// The same with `caption` written under it, if there is anything to write.
    fn over(mut self, pen: &mut Pen, caption: &str, scale: f32) -> Self {
        if !caption.trim().is_empty() {
            let caption = words(pen, caption, scale);
            self.width = self.width.max(caption.width);
            self.height += CAPTION_GAP * scale + caption.height;
            self.caption = Some(caption);
        }
        self
    }

    fn text(pen: &mut Pen, text: &str, scale: f32) -> Self {
        let block = words(pen, text, scale);
        let (width, height) = (block.width, block.height);
        Self::boxed(Kind::Text(block), width, height)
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
        let kind = Kind::Picture {
            pixels,
            width,
            height,
            plays,
            badge,
            caption,
        };
        Self::boxed(kind, width.max(caption_width), height + caption_height)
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
        if let Some(caption) = &mut self.caption {
            let under = top + whole_height - caption.height;
            pen.write(canvas, caption, left, under, WHITE);
        }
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
            Kind::Voice(voice) => voice.draw(pen, canvas, left, top, scale),
            Kind::Card(card) => card.draw(pen, canvas, left, top, scale),
            Kind::Poll(poll) => poll.draw(pen, canvas, left, top, scale),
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

impl Voice {
    /// The voice message placed, with the width and the height it takes.
    fn new(
        pen: &mut Pen,
        waveform: &[u8],
        duration: &str,
        color: Color,
        scale: f32,
    ) -> (Self, f32, f32) {
        let duration = line(pen, duration, NAME_SIZE, Weight::NORMAL, LINE_WIDTH, scale);
        #[expect(clippy::cast_precision_loss, reason = "there are a few dozen bars")]
        let wave = BARS as f32 * (BAR + BAR_GAP) - BAR_GAP;
        let width = (VOICE_BUTTON + wave + 2.0 * PART_GAP) * scale + duration.width;
        let voice = Self {
            bars: bars(waveform),
            duration,
            color,
        };
        (voice, width, VOICE_BUTTON * scale)
    }

    fn draw(&mut self, pen: &mut Pen, canvas: &mut Pixmap, left: f32, top: f32, scale: f32) {
        let radius = VOICE_BUTTON * scale / 2.0;
        let middle = top + radius;
        draw_play(canvas, left + radius, middle, radius, self.color);

        let mut bar_left = left + (VOICE_BUTTON + PART_GAP) * scale;
        for bar in self.bars {
            let height = (BAR_LOWEST + (BAR_HIGHEST - BAR_LOWEST) * bar) * scale;
            let width = BAR * scale;
            let shape = rounded(bar_left, middle - height / 2.0, width, height, width / 2.0);
            if let Some(shape) = shape {
                fill(canvas, &shape, &plain(self.color));
            }
            bar_left += (BAR + BAR_GAP) * scale;
        }
        let after = bar_left + (PART_GAP - BAR_GAP) * scale;
        let above = middle - self.duration.height / 2.0;
        pen.write(canvas, &mut self.duration, after, above, MUTED);
    }
}

impl Card {
    /// The card placed, with the width it takes.
    fn new(
        pen: &mut Pen,
        icon: Icon,
        title: &str,
        detail: &str,
        color: Color,
        scale: f32,
    ) -> (Self, f32) {
        let room = LINE_WIDTH - ICON - PART_GAP;
        let title = shortened(title, LONGEST_LINE);
        let title = line(pen, &title, TEXT_SIZE, Weight::SEMIBOLD, room, scale);
        let detail = Some(shortened(detail, LONGEST_LINE))
            .filter(|detail| !detail.is_empty())
            .map(|detail| line(pen, &detail, NAME_SIZE, Weight::NORMAL, room, scale));
        let (detail_width, detail_height) = detail
            .as_ref()
            .map_or((0.0, 0.0), |detail| (detail.width, detail.height));
        let width = (ICON + PART_GAP) * scale + title.width.max(detail_width);
        let card = Self {
            icon,
            height: (ICON * scale).max(title.height + detail_height),
            title,
            detail,
            color,
        };
        (card, width)
    }

    fn draw(&mut self, pen: &mut Pen, canvas: &mut Pixmap, left: f32, top: f32, scale: f32) {
        let radius = ICON * scale / 2.0;
        let middle = top + self.height / 2.0;
        if let Some(circle) = PathBuilder::from_circle(left + radius, middle, radius) {
            fill(canvas, &circle, &plain(self.color));
        }
        let corner = radius - ICON_BOX * scale / 2.0;
        let (icon_left, icon_top) = (left + corner, middle - radius + corner);
        draw_icon(canvas, self.icon, icon_left, icon_top, scale, self.color);

        let detail_height = self.detail.as_ref().map_or(0.0, |detail| detail.height);
        let beside = left + (ICON + PART_GAP) * scale;
        let mut line_top = top + (self.height - self.title.height - detail_height) / 2.0;
        pen.write(canvas, &mut self.title, beside, line_top, WHITE);
        line_top += self.title.height;
        if let Some(detail) = &mut self.detail {
            pen.write(canvas, detail, beside, line_top, MUTED);
        }
    }
}

impl Poll {
    /// The poll placed, with the width and the height it takes.
    fn new(pen: &mut Pen, question: &str, options: &[String], scale: f32) -> (Self, f32, f32) {
        let question = shortened(question, LONGEST_QUESTION);
        let weight = Weight::SEMIBOLD;
        let question = line(pen, &question, TEXT_SIZE, weight, LINE_WIDTH, scale);
        let room = LINE_WIDTH - RING - PART_GAP;
        let options: Vec<Block> = options
            .iter()
            .take(MOST_OPTIONS)
            .map(|option| {
                let option = shortened(option, LONGEST_OPTION);
                line(pen, &option, TEXT_SIZE, Weight::NORMAL, room, scale)
            })
            .collect();
        let (mut width, mut height) = (question.width, question.height);
        for option in &options {
            width = width.max((RING + PART_GAP) * scale + option.width);
            height += OPTION_GAP * scale + option.height;
        }
        (Self { question, options }, width, height)
    }

    fn draw(&mut self, pen: &mut Pen, canvas: &mut Pixmap, left: f32, top: f32, scale: f32) {
        pen.write(canvas, &mut self.question, left, top, WHITE);
        let mut option_top = top + self.question.height;
        let radius = RING * scale / 2.0;
        let stroke = Stroke {
            width: RING_LINE * scale,
            ..Stroke::default()
        };
        for option in &mut self.options {
            option_top += OPTION_GAP * scale;
            // The ring stands in the middle of the first line.
            let middle = option_top + TEXT_SIZE.1 * scale / 2.0;
            if let Some(ring) = PathBuilder::from_circle(left + radius, middle, radius) {
                canvas.stroke_path(&ring, &plain(MUTED), &stroke, Transform::identity(), None);
            }
            let beside = left + (RING + PART_GAP) * scale;
            pen.write(canvas, option, beside, option_top, WHITE);
            option_top += option.height;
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

/// `text` in letters of a `size`, in lines no wider than `room`.
fn line(
    pen: &mut Pen,
    text: &str,
    size: (f32, f32),
    weight: Weight,
    room: f32,
    scale: f32,
) -> Block {
    pen.block(text, (size.0 * scale, size.1 * scale), weight, room * scale)
}

/// The bars a voice message is drawn as, each between 0 and 1: the loudest
/// moment of the share of the `waveform` the bar stands for.
fn bars(waveform: &[u8]) -> [f32; BARS] {
    let mut bars = [0.0; BARS];
    if waveform.is_empty() {
        return bars;
    }
    for (index, bar) in bars.iter_mut().enumerate() {
        let start = index * waveform.len() / BARS;
        let end = ((index + 1) * waveform.len() / BARS).max(start + 1);
        let loudest = waveform[start..end].iter().copied().max().unwrap_or(0);
        *bar = f32::from(loudest.min(LOUDEST)) / f32::from(LOUDEST);
    }
    bars
}

/// Draws `icon` in white in the square whose top left corner is at
/// `(left, top)`, on a circle of the `back` color.
fn draw_icon(canvas: &mut Pixmap, icon: Icon, left: f32, top: f32, scale: f32, back: Color) {
    // The drawings are made on a grid of 18 by 18.
    let at = |x: f32, y: f32| (left + x * scale, top + y * scale);
    let dot = |canvas: &mut Pixmap, x: f32, y: f32, radius: f32, color: Color| {
        let (x, y) = at(x, y);
        if let Some(dot) = PathBuilder::from_circle(x, y, radius * scale) {
            fill(canvas, &dot, &plain(color));
        }
    };
    let shape = |canvas: &mut Pixmap, corners: &[(f32, f32)]| {
        let mut path = PathBuilder::new();
        for (index, (x, y)) in corners.iter().enumerate() {
            let (x, y) = at(*x, *y);
            if index == 0 {
                path.move_to(x, y);
            } else {
                path.line_to(x, y);
            }
        }
        path.close();
        if let Some(path) = path.finish() {
            fill(canvas, &path, &plain(WHITE));
        }
    };

    match icon {
        // A note: a head, a stem and a flag.
        Icon::Audio => {
            dot(canvas, 6.0, 14.0, 3.2, WHITE);
            shape(canvas, &[(7.7, 3.0), (9.2, 3.0), (9.2, 14.0), (7.7, 14.0)]);
            shape(canvas, &[(9.2, 3.0), (14.5, 4.8), (14.5, 8.0), (9.2, 6.2)]);
        }
        // A sheet of paper with a corner cut off.
        Icon::File => shape(
            canvas,
            &[
                (4.0, 1.5),
                (10.5, 1.5),
                (14.0, 5.0),
                (14.0, 16.5),
                (4.0, 16.5),
            ],
        ),
        // A pin: a head with a hole in it and a point under it.
        Icon::Place => {
            dot(canvas, 9.0, 7.0, 5.2, WHITE);
            shape(canvas, &[(4.6, 9.8), (13.4, 9.8), (9.0, 17.0)]);
            dot(canvas, 9.0, 7.0, 2.0, back);
        }
        // A person: a head and shoulders.
        Icon::Contact => {
            dot(canvas, 9.0, 5.8, 3.3, WHITE);
            let mut shoulders = PathBuilder::new();
            let ((x, y), (right, _)) = (at(3.0, 16.0), at(15.0, 16.0));
            let (_, above) = at(3.0, 9.0);
            shoulders.move_to(x, y);
            shoulders.cubic_to(x, above, right, above, right, y);
            shoulders.close();
            if let Some(shoulders) = shoulders.finish() {
                fill(canvas, &shoulders, &plain(WHITE));
            }
        }
        Icon::Other => {
            for x in [3.5, 9.0, 14.5] {
                dot(canvas, x, 9.0, 1.8, WHITE);
            }
        }
    }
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

/// The picture `content` is drawn from, ready to draw. `None` if it has
/// none, or the picture is empty, is neither a WebP nor a JPEG, or is far
/// too large.
pub(super) fn decode(content: &Content) -> Option<Pixmap> {
    let image: &Image = content.image()?;
    let largest = match content {
        Content::Sticker { .. } => LARGEST_STICKER,
        _ => LARGEST_PICTURE,
    };
    let Some((colors, width, height)) = decode_webp(&image.bytes, largest) else {
        return decode_photo(&image.bytes, largest).map(|(picture, _, _)| picture);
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
/// or is wider or higher than `largest`.
pub(super) fn decode_photo(jpeg: &[u8], largest: u32) -> Option<(Pixmap, u16, u16)> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    decoder.decode_headers().ok()?;
    let info = decoder.info()?;
    if u32::from(info.width) > largest || u32::from(info.height) > largest {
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
