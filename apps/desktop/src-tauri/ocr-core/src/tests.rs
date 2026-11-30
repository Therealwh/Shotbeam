use super::*;

fn rect(left: u32, top: u32, right: u32, bottom: u32) -> PixelRect {
    PixelRect {
        left,
        top,
        right,
        bottom,
    }
}

#[test]
fn image_dimensions_bound_both_sides_and_total_area() {
    assert_eq!(checked_dimensions(0, 100), Err(OcrError::InvalidDimensions));
    assert_eq!(checked_dimensions(8193, 1), Err(OcrError::InputTooLarge));
    assert_eq!(checked_dimensions(8192, 4097), Err(OcrError::InputTooLarge));
    assert_eq!(checked_dimensions(8192, 4096), Ok(()));
}

#[test]
fn large_images_fit_engine_without_upscaling_or_zero_sides() {
    assert_eq!(working_dimensions((6000, 3001), 2600), (2600, 1300));
    assert_eq!(working_dimensions((1, 8000), 2600), (1, 2600));
    assert_eq!(working_dimensions((120, 80), 2600), (120, 80));
}

#[test]
fn native_bounds_scale_round_outward_and_clip() {
    assert_eq!(
        physical_bounds([-1.0, 1.25, 12.1, 5.65], (10, 10), (23, 29), 0.0),
        Ok(rect(0, 3, 23, 21))
    );
}

#[test]
fn rotated_bounds_are_mapped_clockwise_around_center() {
    assert_eq!(
        physical_bounds([55.0, 40.0, 10.0, 5.0], (100, 100), (100, 100), 90.0),
        Ok(rect(55, 55, 60, 65))
    );
}

#[test]
fn unusable_geometry_cannot_produce_a_mask() {
    for (geometry, angle) in [
        ([f64::NAN, 0.0, 10.0, 10.0], 0.0),
        ([0.0, 0.0, 0.0, 3.0], 0.0),
        ([101.0, 1.0, 1.0, 3.0], 0.0),
        ([0.0, 0.0, 10.0, 10.0], f64::INFINITY),
    ] {
        assert_eq!(
            physical_bounds(geometry, (100, 100), (100, 100), angle),
            Err(OcrError::InvalidGeometry)
        );
    }
}

#[test]
fn result_budget_rejects_oversized_collections_and_text() {
    assert_eq!(
        WordBudget::check_lines(MAX_LINES + 1),
        Err(OcrError::ResultLimitExceeded)
    );
    assert_eq!(WordBudget::check_line_bytes(MAX_LINE_BYTES), Ok(()));
    assert_eq!(
        WordBudget::check_line_bytes(MAX_LINE_BYTES + 1),
        Err(OcrError::ResultLimitExceeded)
    );
    let mut budget = WordBudget::default();
    assert_eq!(budget.add_words(MAX_WORDS), Ok(()));
    assert_eq!(budget.add_words(1), Err(OcrError::ResultLimitExceeded));
    assert_eq!(
        budget.add_word_text(MAX_WORD_BYTES + 1),
        Err(OcrError::ResultLimitExceeded)
    );
    for _ in 0..(MAX_TEXT_BYTES / MAX_WORD_BYTES) {
        assert_eq!(budget.add_word_text(MAX_WORD_BYTES), Ok(()));
    }
    assert_eq!(budget.add_word_text(1), Err(OcrError::ResultLimitExceeded));
}

fn document(lines: &[&[&str]]) -> OcrResult {
    OcrResult {
        dimensions: (600, 600),
        language: "en-US".to_owned(),
        text: String::new(),
        lines: lines
            .iter()
            .enumerate()
            .map(|(line, words)| {
                let y = line as u32 * 20;
                words
                    .iter()
                    .enumerate()
                    .map(|(n, text)| {
                        let x = n as u32 * 40;
                        OcrWord {
                            text: (*text).to_owned(),
                            bounds: rect(x, y, x + 32, y + 16),
                        }
                    })
                    .collect()
            })
            .collect(),
    }
}

#[test]
fn opaque_suggestions_cover_source_words_and_exclude_separate_labels() {
    macro_rules! check {
        ($words:expr, $kind:ident, $x1:literal, $x2:literal) => {{
            let masks = suggest_opaque_masks(&document(&[&$words])).unwrap();
            assert_eq!(
                masks,
                [MaskSuggestion {
                    kind: SensitiveKind::$kind,
                    bounds: rect($x1, 0, $x2, 18)
                }]
            );
        }};
    }
    check!(["Contact", "(demo", "@", "example.test)"], Email, 38, 154);
    check!(["Server", "192.0.2.1:8080"], IpAddress, 38, 74);
    check!(["Server", "[2001:db8::1]:443"], IpAddress, 38, 74);
    check!(["Call", "+1", "(202)", "555-0143"], Phone, 38, 154);
    check!(
        ["Pay", "4111", "1111", "1111", "1111"],
        PaymentCard,
        38,
        194
    );
    check!(["Password:", "••••••••"], Password, 38, 74);
    check!(["Passphrase:", "\"two", "words\""], Password, 38, 114);
    check!(["API", "key", ":", "demo-secret"], Password, 118, 154);
    check!(["User", "ID:", "test-1742"], Identifier, 78, 114);
    check!(
        ["Id", "550e8400-e29b-41d4-a716-446655440000"],
        Identifier,
        38,
        74
    );
    assert_eq!(MaskSuggestion::FILL_RGBA, [0, 0, 0, 255]);
}

#[test]
fn detectors_reject_invalid_values_and_do_not_join_lines() {
    let result = document(&[
        &["4111-1111-1111-1112"],
        &["999.0.2.1"],
        &["demo@"],
        &["example.test"],
        &["Password:"],
        &["visible"],
        &["2026-11-29"],
        &["user ID is required"],
        &["Ticket", "1234567890"],
    ]);
    // Ticket digits alone are phone-shaped and are intentionally heuristic.
    let masks = suggest_opaque_masks(&result).unwrap();
    assert_eq!(
        masks,
        [MaskSuggestion {
            kind: SensitiveKind::Phone,
            bounds: rect(38, 158, 74, 178)
        }]
    );
}

#[test]
fn disjoint_same_line_matches_stay_separate_and_clip_at_image_edges() {
    let mut result = document(&[&["a@example.test", "or", "b@example.test"]]);
    result.dimensions = (112, 16);
    let masks = suggest_opaque_masks(&result).unwrap();
    assert_eq!(
        masks.iter().map(|m| m.bounds).collect::<Vec<_>>(),
        [rect(0, 0, 34, 16), rect(78, 0, 112, 16)]
    );
}

#[test]
fn excessive_suggestions_fail_instead_of_returning_a_partial_list() {
    let result = document(&vec![&["a@example.test"][..]; MAX_SUGGESTIONS + 1]);
    assert_eq!(
        suggest_opaque_masks(&result),
        Err(OcrError::SuggestionLimitExceeded)
    );
}

#[cfg(not(windows))]
#[test]
fn other_platforms_are_explicitly_unsupported() {
    assert_eq!(
        recognize_png(&[], None).err(),
        Some(OcrError::UnsupportedPlatform)
    );
}

#[cfg(windows)]
fn png_fixture(
    width: u32,
    height: u32,
    color: png::ColorType,
    pixels: &[u8],
    animated: bool,
) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(color);
    if animated {
        encoder.set_animated(1, 0).unwrap();
    }
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(pixels).unwrap();
    writer.finish().unwrap();
    bytes
}

#[cfg(windows)]
#[test]
fn png_decode_rejects_truncated_animated_and_oversized_inputs() {
    let animated = png_fixture(1, 1, png::ColorType::Grayscale, &[0], true);
    assert_eq!(
        image::decode(&animated, 2600).err(),
        Some(OcrError::AnimatedPng)
    );
    let png = png_fixture(8193, 1, png::ColorType::Grayscale, &vec![0; 8193], false);
    assert_eq!(
        image::decode(&png, 2600).err(),
        Some(OcrError::InputTooLarge)
    );
    let mut png = png_fixture(1, 1, png::ColorType::Grayscale, &[0], false);
    png.truncate(png.len() - 4);
    assert_eq!(image::decode(&png, 2600).err(), Some(OcrError::InvalidPng));
    assert_eq!(
        recognize_png(&vec![0; MAX_PNG_BYTES + 1], None).err(),
        Some(OcrError::InputTooLarge)
    );
}

#[cfg(windows)]
#[test]
fn png_decode_flattens_transparency_and_downsamples() {
    let png = png_fixture(
        4,
        1,
        png::ColorType::Rgba,
        &[
            0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255,
        ],
        false,
    );
    let image::GrayImage {
        source,
        working,
        pixels,
    } = image::decode(&png, 2).unwrap();
    assert_eq!((source, working, pixels), ((4, 1), (2, 1), vec![128, 255]));
}

#[cfg(windows)]
#[test]
#[ignore = "requires an installed English Windows OCR language pack"]
fn native_recognizes_a_synthetic_bitmap_and_returns_physical_boxes() {
    let glyphs: [[u8; 7]; 5] = [
        [17, 17, 17, 31, 17, 17, 17], // H
        [31, 16, 16, 30, 16, 16, 31], // E
        [16, 16, 16, 16, 16, 16, 31], // L
        [16, 16, 16, 16, 16, 16, 31], // L
        [14, 17, 17, 17, 17, 17, 14], // O
    ];
    const WIDTH: usize = 180;
    const HEIGHT: usize = 72;
    let mut pixels = vec![255; WIDTH * HEIGHT];
    for (i, glyph) in glyphs.iter().enumerate() {
        for (y, row) in glyph.iter().enumerate() {
            for x in 0..5 {
                if row & (16 >> x) != 0 {
                    for dy in 0..4 {
                        for dx in 0..4 {
                            pixels[(20 + y * 4 + dy) * WIDTH + 28 + i * 24 + x * 4 + dx] = 0;
                        }
                    }
                }
            }
        }
    }
    let png = png_fixture(
        WIDTH as u32,
        HEIGHT as u32,
        png::ColorType::Grayscale,
        &pixels,
        false,
    );
    // Each request creates a new WinRT worker. Exercise the next worker too
    // so a single successful activation cannot hide a stale factory.
    for _ in 0..2 {
        let result = recognize_png(&png, Some("en-US"))
            .unwrap_or_else(|error| panic!("native OCR failed: {error}"));
        assert_eq!(result.dimensions(), (180, 72));
        assert!(result.language().starts_with("en"));
        assert!(result.text().to_ascii_uppercase().contains("HELLO"));
        let word = result
            .lines()
            .flatten()
            .find(|word| word.text().eq_ignore_ascii_case("HELLO"))
            .unwrap();
        let bounds = word.bounds();
        assert!((20..=36).contains(&bounds.left) && (12..=28).contains(&bounds.top));
        assert!((135..=155).contains(&bounds.right) && (40..=56).contains(&bounds.bottom));
    }
}
