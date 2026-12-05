macro_rules! font {
    ($file:literal) => {
        include_bytes!(concat!(
            "../../hololive-api/internal/planes/bot/internal/assets/fonts/",
            $file
        ))
    };
}

pub const PRETENDARD_REGULAR: &[u8] = font!("Pretendard-Regular.ttf");
pub const PRETENDARD_BOLD: &[u8] = font!("Pretendard-Bold.ttf");
pub const PRETENDARD_EXTRA_BOLD: &[u8] = font!("Pretendard-ExtraBold.ttf");
pub const YEON_SUNG: &[u8] = font!("YeonSung-Regular.ttf");
pub const JUA: &[u8] = font!("Jua-Regular.ttf");
pub const BLACK_HAN_SANS: &[u8] = font!("BlackHanSans-Regular.ttf");
pub const DO_HYEON: &[u8] = font!("DoHyeon-Regular.ttf");
pub const BAGEL_FAT_ONE: &[u8] = font!("BagelFatOne-Regular.ttf");
pub const NOTO_SANS_JP: &[u8] = font!("NotoSansJP-Regular-subset.ttf");
