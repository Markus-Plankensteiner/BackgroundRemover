//! Licences of the models and libraries. They have to travel along with the program.

const TEXTS: [(&str, &str); 7] = [
    (
        "BEN3, a background removal model built with DINOv3 (DINOv3 License)\nThe model is downloaded from its author. A small file inside this program changes it on this computer, so that it needs less graphics memory.",
        include_str!("../licences/dinov3.txt"),
    ),
    (
        "Lucida, Copyright 2026 Pink Pixel, and SAM 2.1, Copyright Meta Platforms (Apache License 2.0)\nThe models are downloaded from their authors. Small files inside this program change them on this computer, so that they need less graphics memory.",
        include_str!("../licences/apache-2.0.txt"),
    ),
    (
        "SAM 3 (SAM License)\nThe model is only downloaded when asked for. Small files inside this program change it on this computer, so that it needs less graphics memory.",
        include_str!("../licences/sam.txt"),
    ),
    ("ONNX Runtime", include_str!("../licences/onnxruntime.txt")),
    ("DirectML", include_str!("../licences/directml.txt")),
    ("Software inside DirectML", include_str!("../licences/directml-third-party.txt")),
    ("Software inside ONNX Runtime", include_str!("../licences/onnxruntime-third-party.txt")),
];

/// All of them in one text file with Windows line ends.
pub fn text() -> String {
    let line = "=".repeat(80);
    let mut o = String::from("Models and libraries that Background Remover uses, and their licences.\nThe window is made with Slint (https://slint.dev).\n");
    for (title, text) in TEXTS {
        o += &format!("\n{line}\n{title}\n{line}\n\n{text}");
    }
    o.replace('\n', "\r\n")
}

#[cfg(test)]
mod tests {
    #[test]
    fn everything_is_there_once() {
        let t = super::text();
        for part in ["DINO Materials", "SAM Materials", "Apache License", "Microsoft Corporation", "DIRECTML"] {
            assert!(t.contains(part), "{part}");
        }
        assert!(!t.contains("\r\r"));
    }
}
