use caution_gfx::*;
#[test]
fn go_font_key_golden() {
    let expected = include_str!("fixtures/font_keys.txt");
    let mut actual = String::new();
    for size in [0., 0., 14., 0.0001, 0.00001, 1000000., 1.2345678e8] {
        actual.push_str(
            &new_font(
                size,
                FontOpts {
                    weight: 700,
                    italic: true,
                    mono: true,
                    family: "Inter".into(),
                },
            )
            .key,
        );
        actual.push('\n');
    }
    assert_eq!(actual, expected);
}
