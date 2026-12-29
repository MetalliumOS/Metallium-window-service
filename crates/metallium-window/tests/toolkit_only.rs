//! Apps draw their controls with the toolkit (`metallium_window::ui`), so that one change of it changes them all. A fill of an app's own fails this test, unless a
//! comment on the line above says `own drawing:` and why it is no control.

#[test]
fn apps_draw_no_controls_of_their_own() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../os/src/bin");
    // (the shell draws itself: the home screen and SystemUI)
    let shell = ["start.rs", "systemui.rs", "uikit.rs"];
    let mut found = Vec::new();
    for file in std::fs::read_dir(dir).unwrap() {
        let path = file.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !name.ends_with(".rs") || shell.contains(&name.as_str()) {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let mut above = "";
        for (n, line) in source.lines().enumerate() {
            if (line.contains(".fill(Rect") || line.contains(".fill(at(") || line.contains("fill_round(")) && !above.contains("own drawing:") {
                found.push(format!("{name}:{}: {}", n + 1, line.trim()));
            }
            above = line;
        }
    }
    assert!(found.is_empty(), "draw with the toolkit (add the control to paint.rs if it has none):\n{}", found.join("\n"));
}
