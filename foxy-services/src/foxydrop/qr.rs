//! GUI-independent QR modules. Renderers add a four-module quiet zone.
pub struct QrMatrix {
    pub width: usize,
    /// Row-major modules, true for dark and false for light.
    pub dark: Vec<bool>,
}

pub fn qr_matrix(url: &str) -> Option<QrMatrix> {
    let qr = qrcode::QrCode::new(url.as_bytes()).ok()?;
    Some(QrMatrix {
        width: qr.width(),
        dark: qr.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_modules_match_the_existing_encoder() {
        let address = "http://192.168.1.2:8070";
        let original = qrcode::QrCode::new(address.as_bytes()).unwrap();
        let matrix = qr_matrix(address).unwrap();
        assert_eq!(matrix.width, original.width());
        assert_eq!(matrix.dark.len(), matrix.width * matrix.width);
        assert!(matrix.dark.iter().any(|&v| v));
        assert!(matrix.dark.iter().any(|&v| !v));
        for (dark, color) in matrix.dark.iter().zip(original.to_colors()) {
            assert_eq!(*dark, color == qrcode::Color::Dark);
        }
        assert!(qr_matrix(&"x".repeat(10_000)).is_none());
    }
}
