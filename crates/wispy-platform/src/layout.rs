//! Pure decision only; HWND discovery lives in windows.rs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Raised,
    Legacy,
    Unavailable,
}

pub fn detect(progman_ex_style: u32, defview_in_progman: bool, legacy_pair: bool) -> Layout {
    const WS_EX_NOREDIRECTIONBITMAP: u32 = 0x0020_0000;
    if progman_ex_style & WS_EX_NOREDIRECTIONBITMAP != 0 && defview_in_progman {
        Layout::Raised
    } else if legacy_pair {
        Layout::Legacy
    } else {
        Layout::Unavailable
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_both_raised_signals() {
        assert_eq!(detect(0x0020_0000, true, false), Layout::Raised);
        assert_eq!(detect(0x0028_0080, true, false), Layout::Raised);
        assert_eq!(detect(0x0020_0000, false, false), Layout::Unavailable);
        assert_eq!(detect(0x0008_0080, true, false), Layout::Unavailable);
        assert_eq!(detect(0, false, true), Layout::Legacy);
        assert_eq!(detect(0x0020_0000, true, true), Layout::Raised);
    }
}
