//! Colors used for Decoder operations, spans, and wash backgrounds.

use egui::Color32;

use crate::decoder as engine;
use crate::theme;

pub(super) fn transform_color(transform: engine::Transform) -> Color32 {
    match transform {
        engine::Transform::Plain => theme::text_muted(),
        engine::Transform::Decode(codec) | engine::Transform::Encode(codec) => codec_color(codec),
        engine::Transform::Hash(_) => hash_color(),
    }
}

pub(super) fn tag_color(tag: engine::ColorTag) -> Color32 {
    match tag {
        engine::ColorTag::Codec(codec) => codec_color(codec),
        engine::ColorTag::Hash => hash_color(),
        engine::ColorTag::Plain => theme::text(),
    }
}

pub(super) fn tag_wash(tag: engine::ColorTag) -> Color32 {
    match tag {
        engine::ColorTag::Codec(codec) => codec_wash(codec),
        engine::ColorTag::Hash => theme::pair(0xf1edf9, 0x372d4a),
        engine::ColorTag::Plain => Color32::TRANSPARENT,
    }
}

pub(super) fn codec_color(codec: engine::Codec) -> Color32 {
    match codec {
        engine::Codec::Url => theme::pair(0xc0392b, 0xff9c90),
        engine::Codec::Html => theme::pair(0xc26a00, 0xffbe77),
        engine::Codec::Base64 => theme::pair(0x8c8600, 0xe4d97e),
        engine::Codec::AsciiHex => theme::pair(0x2f7d4f, 0x87dfa8),
        engine::Codec::Hex => theme::pair(0x2f6f9f, 0x8dc5ff),
        engine::Codec::Octal => theme::pair(0x00838a, 0x7cdbdf),
        engine::Codec::Binary => theme::pair(0xa32aa3, 0xf5a4f5),
        engine::Codec::Gzip => theme::pair(0x8a4b1f, 0xeeb88f),
    }
}

fn codec_wash(codec: engine::Codec) -> Color32 {
    match codec {
        engine::Codec::Url => theme::pair(0xfdeeec, 0x442729),
        engine::Codec::Html => theme::pair(0xfdf2e3, 0x402e21),
        engine::Codec::Base64 => theme::pair(0xfaf8dc, 0x383519),
        engine::Codec::AsciiHex => theme::pair(0xecf6ef, 0x1e3a2c),
        engine::Codec::Hex => theme::pair(0xecf1f9, 0x23364c),
        engine::Codec::Octal => theme::pair(0xe7f5f5, 0x19383d),
        engine::Codec::Binary => theme::pair(0xf7ecf7, 0x3a2540),
        engine::Codec::Gzip => theme::pair(0xf4ede8, 0x3a2b22),
    }
}

fn hash_color() -> Color32 {
    theme::pair(0x6b4aa8, 0xc4afff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transform_and_tag_colors_follow_the_same_palette() {
        assert_eq!(
            transform_color(engine::Transform::Plain),
            theme::text_muted()
        );
        assert_eq!(tag_color(engine::ColorTag::Plain), theme::text());

        for codec in engine::Codec::ALL {
            let color = codec_color(codec);
            assert_eq!(transform_color(engine::Transform::Decode(codec)), color);
            assert_eq!(transform_color(engine::Transform::Encode(codec)), color);
            assert_eq!(tag_color(engine::ColorTag::Codec(codec)), color);
        }

        let hash = hash_color();
        assert_eq!(
            transform_color(engine::Transform::Hash(engine::HashAlgorithm::Sha256)),
            hash
        );
        assert_eq!(tag_color(engine::ColorTag::Hash), hash);
    }

    #[test]
    fn wash_colors_match_their_tag_family() {
        for codec in engine::Codec::ALL {
            assert_eq!(tag_wash(engine::ColorTag::Codec(codec)), codec_wash(codec));
        }
        assert_eq!(
            tag_wash(engine::ColorTag::Hash),
            Color32::from_rgb(0xf1, 0xed, 0xf9)
        );
        assert_eq!(tag_wash(engine::ColorTag::Plain), Color32::TRANSPARENT);
    }
}
