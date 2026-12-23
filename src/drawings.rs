//! Draws the stickers that move without being videos. Telegram keeps them as
//! programs: a `.tgs` file is a packed Lottie animation, and nothing in it is
//! a picture until it is drawn.

use std::io::Read;

use anyhow::{Context, Result, ensure};
use flate2::read::GzDecoder;
use rasterlottie::{Animation, Layer, RenderConfig, Renderer, Rgba8, ShapeItem};

use crate::frames::{STICKER_FRAMES, STICKER_SIDE};

/// The side of a sticker, as Telegram has them.
const SIDE: u16 = 512;
/// How much a sticker may unpack to, in bytes. A file can claim to hold any
/// amount; the stickers people send hold less than one megabyte.
const MOST_BYTES: u64 = 8 * 1024 * 1024;
/// How many layers one frame may take, those that layers are made of counted
/// as often as they are shown. The stickers people send take up to five hundred.
const MOST_LAYERS: usize = 4000;
/// How deep layers may be made of layers. In stickers it is five at most.
const DEEPEST: usize = 12;

/// Pictures of the sticker in the file `tgs`, evenly spaced in time and in the
/// order they are shown, on white. It takes a while, so it is not to be done
/// where others wait.
pub fn frames(tgs: &[u8]) -> Result<Vec<Vec<u8>>> {
    let mut text = String::new();
    let read = (GzDecoder::new(tgs).take(MOST_BYTES))
        .read_to_string(&mut text)
        .context("the sticker cannot be unpacked")?;
    ensure!(
        (read as u64) < MOST_BYTES,
        "the sticker unpacks to too much"
    );
    let animation = Animation::from_json_str(&text).context("not an animation")?;
    let size = (animation.width, animation.height);
    ensure!(
        size == (SIDE.into(), SIDE.into()),
        "a sticker is not {size:?} large"
    );
    ensure!(is_bounded(&animation), "the sticker takes too much to draw");

    let prepared = Renderer::default().prepare(&animation)?;
    let mut config = RenderConfig::default();
    config.background = Rgba8::new(255, 255, 255, 255);
    config.scale = f32::from(STICKER_SIDE) / f32::from(SIDE);
    let length = animation.out_point - animation.in_point;
    (0..STICKER_FRAMES)
        .map(|index| {
            let part = (f32::from(index) + 0.5) / f32::from(STICKER_FRAMES);
            let frame = prepared.render_frame(animation.in_point + length * part, config)?;
            let mut webp = Vec::new();
            image_webp::WebPEncoder::new(&mut webp)
                .encode(
                    &frame.pixels,
                    frame.width,
                    frame.height,
                    image_webp::ColorType::Rgba8,
                )
                .context("cannot pack a frame")?;
            Ok(webp)
        })
        .collect()
}

/// Whether drawing `animation` comes to an end soon. What draws it follows
/// whatever is written there: a layer made of itself takes all the memory
/// there is, and the bot goes down with it.
fn is_bounded(animation: &Animation) -> bool {
    layers_left(animation, &animation.layers, MOST_LAYERS, DEEPEST).is_some()
}

/// How many of the `left` layers are left after `layers` are drawn, which may
/// be made of others up to `depth` deep. `None` when that is not enough.
fn layers_left(
    animation: &Animation,
    layers: &[Layer],
    left: usize,
    depth: usize,
) -> Option<usize> {
    let depth = depth.checked_sub(1)?;
    layers.iter().try_fold(left, |left, layer| {
        if multiplies(&layer.shapes) {
            return None;
        }
        let left = left.checked_sub(1)?;
        let made_of = (layer.ref_id.as_ref())
            .and_then(|id| animation.assets.iter().find(|asset| asset.id == *id));
        match made_of {
            Some(asset) => layers_left(animation, &asset.layers, left, depth),
            None => Some(left),
        }
    })
}

/// Whether `shapes` hold one that says itself how much of it there is: a
/// repeater or a star. Telegram allows neither in a sticker.
fn multiplies(shapes: &[ShapeItem]) -> bool {
    (shapes.iter())
        .any(|shape| matches!(shape.item_type.as_str(), "rp" | "sr") || multiplies(&shape.items))
}

#[cfg(test)]
pub mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::GzEncoder;
    use serde_json::{Value, json};

    use super::frames;

    fn packed(animation: &Value) -> Vec<u8> {
        let mut packer = GzEncoder::new(Vec::new(), Compression::fast());
        packer.write_all(animation.to_string().as_bytes()).unwrap();
        packer.finish().unwrap()
    }

    /// An animation of two seconds with these `layers`, made of `assets`.
    fn animation(layers: &Value, assets: &Value) -> Value {
        json!({"v": "5.5.2", "fr": 60, "ip": 0, "op": 120, "w": 512, "h": 512,
            "layers": layers, "assets": assets})
    }

    /// A layer that shows `shapes` where `place` says.
    fn layer(shapes: &Value, place: &Value) -> Value {
        json!({"ty": 4, "ind": 1, "ip": 0, "op": 120, "st": 0, "shapes": shapes,
            "ks": {"p": place, "a": {"a": 0, "k": [0, 0]}, "s": {"a": 0, "k": [100, 100]},
                "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}}})
    }

    /// A layer that shows the layers of the asset `id`.
    fn made_of(id: &str) -> Value {
        json!({"ty": 0, "refId": id, "ind": 1, "ip": 0, "op": 120, "st": 0, "ks": {},
            "w": 512, "h": 512})
    }

    /// A black square.
    fn square() -> Value {
        json!([
            {"ty": "rc", "p": {"a": 0, "k": [0, 0]}, "s": {"a": 0, "k": [100, 100]},
                "r": {"a": 0, "k": 0}},
            {"ty": "fl", "c": {"a": 0, "k": [0, 0, 0, 1]}, "o": {"a": 0, "k": 100}},
        ])
    }

    fn standing() -> Value {
        json!({"a": 0, "k": [256, 256]})
    }

    /// A sticker on which a black square goes from the left to the right.
    pub fn moving_square() -> Vec<u8> {
        let ease = json!({"x": [0.5], "y": [0.5]});
        let place = json!({"a": 1, "k": [
            {"t": 0, "s": [60, 256], "e": [450, 256], "i": ease, "o": ease},
            {"t": 120, "s": [450, 256]},
        ]});
        packed(&animation(&json!([layer(&square(), &place)]), &json!([])))
    }

    /// The colors of a picture, 256 pixels wide and high, one pixel after another.
    fn pixels(webp: &[u8]) -> Vec<[u8; 4]> {
        let mut decoder = image_webp::WebPDecoder::new(std::io::Cursor::new(webp)).unwrap();
        assert_eq!(decoder.dimensions(), (256, 256));
        let mut colors = vec![0; decoder.output_buffer_size().unwrap()];
        decoder.read_image(&mut colors).unwrap();
        let size = if decoder.has_alpha() { 4 } else { 3 };
        (colors.chunks_exact(size))
            .map(|color| [color[0], color[1], color[2], *color.get(3).unwrap_or(&255)])
            .collect()
    }

    #[test]
    fn a_sticker_is_drawn_six_times_as_it_moves() {
        let seen = frames(&moving_square()).unwrap();

        assert_eq!(seen.len(), 6);
        let places: Vec<_> = (seen.iter())
            .map(|webp| {
                let pixels = pixels(webp);
                assert_eq!(pixels[0], [255, 255, 255, 255]);
                let line = &pixels[128 * 256..][..256];
                line.iter()
                    .position(|color| *color == [0, 0, 0, 255])
                    .unwrap()
            })
            .collect();
        assert!(places.is_sorted_by(|one, next| one < next), "{places:?}");
    }

    #[test]
    fn a_sticker_made_of_layers_within_layers_is_drawn() {
        let assets = json!([
            {"id": "inner", "layers": [layer(&square(), &standing())]},
            {"id": "outer", "layers": [made_of("inner")]},
        ]);
        let seen = frames(&packed(&animation(&json!([made_of("outer")]), &assets))).unwrap();
        assert_eq!(pixels(&seen[0])[128 * 256 + 128], [0, 0, 0, 255]);
    }

    #[test]
    fn a_sticker_that_would_never_be_done_is_not_drawn() {
        // One that shows itself, and one whose layers double sixty times over.
        let itself = json!([{"id": "0", "layers": [made_of("0")]}]);
        let doubled: Vec<_> = (0..60)
            .map(|id| {
                let next = made_of(&(id + 1).to_string());
                json!({"id": id.to_string(), "layers": [next, next]})
            })
            .collect();
        for assets in [itself, Value::from(doubled)] {
            let sticker = animation(&json!([made_of("0")]), &assets);
            assert!(frames(&packed(&sticker)).is_err());
        }
    }

    #[test]
    fn shapes_that_multiply_themselves_are_not_drawn() {
        let many = json!({"a": 0, "k": 1e12});
        for shape in [
            json!({"ty": "rp", "c": many, "o": {"a": 0, "k": 0}, "tr": {}}),
            json!({"ty": "sr", "sy": 2, "pt": many, "p": {"a": 0, "k": [0, 0]}}),
        ] {
            let mut shapes = square();
            shapes.as_array_mut().unwrap().push(shape);
            for shapes in [shapes.clone(), json!([{"ty": "gr", "it": shapes}])] {
                let sticker = animation(&json!([layer(&shapes, &standing())]), &json!([]));
                assert!(frames(&packed(&sticker)).is_err(), "{shapes}");
            }
        }
    }

    #[test]
    fn what_is_no_sticker_is_not_drawn() {
        let mut huge = animation(&json!([]), &json!([]));
        huge["w"] = json!(100_000);
        let mut endless = animation(&json!([]), &json!([]));
        endless["nm"] = Value::from(" ".repeat(9_000_000));
        for bytes in [
            packed(&huge),
            packed(&endless),
            packed(&json!({"v": "5"})),
            b"<html>".to_vec(),
            Vec::new(),
        ] {
            assert!(frames(&bytes).is_err());
        }
    }
}
