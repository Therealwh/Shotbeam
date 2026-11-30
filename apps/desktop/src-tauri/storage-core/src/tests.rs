use super::*;

#[test]
fn accepts_only_canonical_v4_capture_ids() {
    let id = "53dd6574-6678-4e6a-bc17-c56bc948fe88";
    assert!(valid_id(id));
    for invalid in [
        "53DD6574-6678-4E6A-BC17-C56BC948FE88",
        "53dd657466784e6abc17c56bc948fe88",
        "53dd6574-6678-7e6a-bc17-c56bc948fe88",
        "53dd6574-6678-4e6a-4c17-c56bc948fe88",
        "../53dd6574-6678-4e6a-bc17-c56bc948fe88",
    ] {
        assert!(!valid_id(invalid), "unexpectedly accepted {invalid}");
    }
}

#[test]
fn validates_the_remaining_editor_annotation_shapes() {
    let project = serde_json::json!({
        "version": 1,
        "source": {"width": 2, "height": 3},
        "operations": [
            {"kind": "arrow", "color": "#112233", "size": 1, "from": {"x": 0, "y": 0}, "to": {"x": 2, "y": 3}},
            {"kind": "rectangle", "color": "#112233", "size": 1, "from": {"x": 0, "y": 0}, "to": {"x": 2, "y": 3}},
            {"kind": "ellipse", "color": "#112233", "size": 1, "from": {"x": 0, "y": 0}, "to": {"x": 2, "y": 3}},
            {"kind": "freehand", "color": "#112233", "size": 1.5, "points": [{"x": 0.5, "y": 0.5}, {"x": 2, "y": 3}]},
            {"kind": "step", "color": "#112233", "size": 1, "at": {"x": 2, "y": 3}, "number": 1},
            {"kind": "blur", "rect": {"x": 0, "y": 0, "width": 2, "height": 3}, "strength": 64},
            {"kind": "pixelate", "rect": {"x": 0, "y": 0, "width": 1, "height": 1}, "strength": 1}
        ]
    });
    let source = NewCapture {
        width: 2,
        height: 3,
    };
    validate_project(&project.to_string(), source).unwrap();
    for (operation, field, invalid) in [
        (0, "color", serde_json::json!("red")),
        (1, "size", serde_json::json!(257)),
        (2, "to", serde_json::json!({"x": 3, "y": 0})),
        (3, "points", serde_json::json!([])),
        (4, "number", serde_json::json!(9_007_199_254_740_992_u64)),
        (5, "strength", serde_json::json!(65)),
        (
            6,
            "rect",
            serde_json::json!({"x": 0, "y": 0, "width": 2, "height": 4}),
        ),
    ] {
        let mut project = project.clone();
        project["operations"][operation][field] = invalid;
        assert!(matches!(
            validate_project(&project.to_string(), source),
            Err(Error::InvalidProject)
        ));
    }
}

#[test]
fn rejects_invalid_new_annotations_in_the_current_canvas_space() {
    let operations = [
        serde_json::json!({"kind": "line", "color": "#112233", "size": 2, "from": {"x": 0, "y": 0}, "to": {"x": 2, "y": 1}}),
        serde_json::json!({"kind": "roundedRectangle", "color": "#112233", "size": 2, "from": [-1, 0], "to": {"x": 1, "y": 1}}),
        serde_json::json!({"kind": "marker", "color": "#112233", "size": 16, "points": []}),
        serde_json::json!({"kind": "highlighter", "color": "#ffe44d", "size": 20, "opacity": 0.9, "points": [{"x": 1, "y": 1}]}),
        serde_json::json!({"kind": "sticker", "at": {"x": 1, "y": 1}, "symbol": "arbitrary", "size": 32}),
        serde_json::json!({"kind": "sticker", "at": {"x": 1, "y": 1}, "symbol": "thumbsUp", "size": 257}),
        serde_json::json!({"kind": "magnifier", "rect": {"x": 1, "y": 0, "width": 1, "height": 1}, "zoom": 2}),
        serde_json::json!({"kind": "magnifier", "rect": {"x": 0, "y": 0, "width": 1, "height": 1}, "zoom": 1}),
    ];
    let source = NewCapture {
        width: 2,
        height: 3,
    };
    for operation in operations {
        let project = serde_json::json!({
            "version": 1,
            "source": {"width": 2, "height": 3},
            "operations": [{"kind": "resize", "width": 1, "height": 1}, operation]
        });
        assert!(
            matches!(
                validate_project(&project.to_string(), source),
                Err(Error::InvalidProject)
            ),
            "accepted {operation}"
        );
    }
}

#[test]
fn validates_version_one_framing_against_the_final_image_size() {
    let source = NewCapture {
        width: 2,
        height: 3,
    };
    let project = serde_json::json!({
        "version": 1,
        "source": {"width": 2, "height": 3},
        "operations": [{"kind": "resize", "width": 120, "height": 80}],
        "framing": {"padding": 10, "borderWidth": 2, "borderColor": "#ffffff", "background": "#203040", "shadow": 4}
    });
    validate_project(&project.to_string(), source).unwrap();

    let mut oversized = project.clone();
    oversized["operations"][0] =
        serde_json::json!({"kind": "resize", "width": 8192, "height": 8192});
    assert!(matches!(
        validate_project(&oversized.to_string(), source),
        Err(Error::InvalidProject)
    ));

    for invalid in [
        serde_json::Value::Null,
        serde_json::json!([10, 2, "#ffffff", "#203040", 4]),
        serde_json::json!({"padding": 10, "borderWidth": 2, "borderColor": "#ffffff", "shadow": 4}),
        serde_json::json!({"padding": 257, "borderWidth": 2, "borderColor": "#ffffff", "background": "transparent", "shadow": 4}),
        serde_json::json!({"padding": 1.5, "borderWidth": 2, "borderColor": "#ffffff", "background": "transparent", "shadow": 4}),
        serde_json::json!({"padding": 10, "borderWidth": -1, "borderColor": "#ffffff", "background": "transparent", "shadow": 4}),
        serde_json::json!({"padding": 10, "borderWidth": 2, "borderColor": "white", "background": "transparent", "shadow": 4}),
        serde_json::json!({"padding": 10, "borderWidth": 2, "borderColor": "#ffffff", "background": "#fff", "shadow": 4}),
        serde_json::json!({"padding": 10, "borderWidth": 2, "borderColor": "#ffffff", "background": "transparent", "shadow": 65}),
    ] {
        let mut invalid_project = project.clone();
        invalid_project["framing"] = invalid;
        assert!(
            matches!(
                validate_project(&invalid_project.to_string(), source),
                Err(Error::InvalidProject)
            ),
            "accepted {}",
            invalid_project["framing"]
        );
    }
}

#[test]
fn project_operation_count_is_bounded_below_the_byte_limit() {
    let operation = serde_json::json!({"kind": "flip", "axis": "horizontal"});
    let mut project = serde_json::json!({
        "version": 1,
        "source": {"width": 1, "height": 1},
        "operations": vec![operation.clone(); 4096],
    });
    let source = NewCapture {
        width: 1,
        height: 1,
    };
    validate_project(&project.to_string(), source).unwrap();
    project["operations"]
        .as_array_mut()
        .unwrap()
        .push(operation);
    assert!(matches!(
        validate_project(&project.to_string(), source),
        Err(Error::InvalidProject)
    ));
}

#[test]
fn uses_the_fixed_bundled_sqlite_release() {
    assert_eq!(rusqlite::version(), "3.53.2");
}

#[test]
fn storage_can_be_shared_as_app_state() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Storage>();
}
