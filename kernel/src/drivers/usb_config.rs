//! Read-only USB configuration descriptor walker shared by the host controllers.

pub fn descriptors(mut data: &[u8]) -> impl Iterator<Item = &[u8]> {
    core::iter::from_fn(move || {
        let len = usize::from(*data.first()?);
        if len < 2 || len > data.len() { data = &[]; return None; }
        let (item, rest) = data.split_at(len);
        data = rest;
        Some(item)
    })
}

pub fn mbim(data: &[u8]) -> bool {
    let mut control = false;
    for d in descriptors(data) {
        match d[1] {
            4 => control = d.len() >= 9 && d[5..8] == [0x02, 0x0e, 0x00],
            // CDC functional descriptor, MBIM subtype (0x1b).
            0x24 if control && d.len() >= 12 && d[2] == 0x1b => return true,
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composite_mbim_detected_after_first_interface() {
        let config = [
            9, 2, 39, 0, 2, 1, 0, 0x80, 25,
            9, 4, 0, 0, 0, 0xff, 0, 0, 0,
            9, 4, 1, 1, 1, 2, 0x0e, 0, 0,
            12, 0x24, 0x1b, 0, 1, 0, 16, 0, 0, 0xdc, 5, 0,
        ];
        assert!(mbim(&config));
        assert!(!mbim(&config[..config.len() - 1]));
        assert!(!mbim(&config[..18]));
        let mut bad = config;
        bad[9] = 1;
        assert!(!mbim(&bad));
    }
}
