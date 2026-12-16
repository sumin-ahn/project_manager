//! 아이콘 자료. 자산 파일(`manager/assets/`)은 그 자리에서 읽기만 한다. 창 아이콘은 tao 가 RGBA 만 받아 `icon.ico` 의 64×64 그림을
//! 푼 RGBA 바이트(`assets/icon-64.rgba`)를 쓴다(세 OS 같은 자료).

/// Linux 데스크톱 등록의 아이콘 파일 바이트.
pub const ICON_PNG_256: &[u8] = include_bytes!("../../../../manager/assets/icon-256.png");
pub const ICON_ICO: &[u8] = include_bytes!("../../../../manager/assets/icon.ico");
pub const ICON_RGBA_64: &[u8] = include_bytes!("../assets/icon-64.rgba");
const ICON_SIDE: u32 = 64;

pub fn window_icon() -> Result<tao::window::Icon, tao::window::BadIcon> {
    tao::window::Icon::from_rgba(ICON_RGBA_64.to_vec(), ICON_SIDE, ICON_SIDE)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG_HEAD: &[u8] = b"\x89PNG\r\n\x1a\n";
    const ICO_HEAD: &[u8] = b"\0\0\x01\0";

    /// 아이콘 파일이 실제 그림이다(Python `test_the_icon_files_are_real_images_in_one_place`). 창 아이콘 자료는 16,384바이트이고
    /// tao 가 받는다.
    #[test]
    fn the_icon_files_are_real_images_and_the_window_icon_is_accepted() {
        assert!(ICON_PNG_256.starts_with(PNG_HEAD));
        assert!(ICON_ICO.starts_with(ICO_HEAD));
        assert_eq!(ICON_RGBA_64.len(), 16_384);
        assert!(window_icon().is_ok());
    }

    /// 창 아이콘 자료가 `icon.ico` 의 64×64 그림을 gdk-pixbuf 로 푼 RGBA 와 바이트로 같다.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_window_icon_bytes_are_the_64_pixel_picture_of_the_ico() {
        use gtk::gdk_pixbuf::Pixbuf;
        let count = usize::from(u16::from_le_bytes([ICON_ICO[4], ICON_ICO[5]]));
        let entry = (0..count).map(|index| &ICON_ICO[6 + 16 * index..6 + 16 * (index + 1)]).find(|entry| entry[0] == 64 && entry[1] == 64)
            .expect("64x64 그림");
        let size = u32::from_le_bytes(entry[8..12].try_into().expect("크기")) as usize;
        let offset = u32::from_le_bytes(entry[12..16].try_into().expect("자리")) as usize;
        let picture = &ICON_ICO[offset..offset + size];
        assert!(picture.starts_with(PNG_HEAD));
        let pixbuf = Pixbuf::from_read(std::io::Cursor::new(picture.to_vec())).expect("PNG 풀기");
        assert_eq!((pixbuf.width(), pixbuf.height(), pixbuf.has_alpha(), pixbuf.n_channels()), (64, 64, true, 4));
        let stride = pixbuf.rowstride() as usize;
        let bytes = pixbuf.read_pixel_bytes();
        let rows: Vec<u8> = (0..64).flat_map(|row| bytes[row * stride..row * stride + 256].to_vec()).collect();
        assert!(rows == ICON_RGBA_64, "창 아이콘 자료가 icon.ico 의 64x64 그림과 다르다");
    }
}
