//! Keep new GPUI colours in the palette, including overlays in new modules.

use std::{fs, path::Path};

#[test]
fn desktop_views_do_not_construct_fixed_colours() {
    fn check(dir: &Path) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                check(&path);
                continue;
            }
            if path.extension().is_none_or(|ext| ext != "rs") || path == Path::new("src/theme.rs") {
                continue;
            }
            for (index, line) in fs::read_to_string(&path).unwrap().lines().enumerate() {
                // Role and profile colours arrive as RGB values from the server.
                if path == Path::new("src/lib.rs") && line.trim() == "Some(gpui::rgb(rgb).into())" {
                    continue;
                }
                let code = line.split("//").next().unwrap();
                for token in code.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
                    let literal = token.strip_prefix("0x").is_some_and(|hex| hex.len() >= 6);
                    let constructor = matches!(
                        token,
                        "rgb"
                            | "rgba"
                            | "hsla"
                            | "white"
                            | "black"
                            | "red"
                            | "blue"
                            | "green"
                            | "yellow"
                            | "opaque_grey"
                    ) && code.contains(&format!("{token}("));
                    assert!(
                        !literal && !constructor,
                        "{}:{}: use theme.rs for UI colours: {line}",
                        path.display(),
                        index + 1
                    );
                }
            }
        }
    }
    check(Path::new("src"));
}
