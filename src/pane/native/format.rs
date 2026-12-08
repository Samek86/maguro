//! Explorer details text. Dates use the short date and short time.
//! Sizes are kilobytes rounded up, like `StrFormatKBSize`. Folders are blank.
//!
//! Callers pass a locale name. `None` is the user locale. Tests pass `en-US`.

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::Globalization::{GetDateFormatEx, GetLocaleInfoEx, GetNumberFormatEx, GetTimeFormatEx, DATE_SHORTDATE, LOCALE_SDECIMAL, LOCALE_STHOUSAND, NUMBERFMTW, TIME_NOSECONDS};
use windows::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
use windows::Win32::System::Time::FileTimeToSystemTime;

/// `filetime` is a UTC `FILETIME` bit pattern. The text is local time.
pub(crate) fn format_filetime(filetime: u64, locale: Option<&str>) -> String {
    let ft = FILETIME { dwLowDateTime: filetime as u32, dwHighDateTime: (filetime >> 32) as u32 };
    let mut local = FILETIME::default();
    let mut st = SYSTEMTIME::default();
    unsafe {
        if FileTimeToLocalFileTime(&ft, &mut local).is_err() || FileTimeToSystemTime(&local, &mut st).is_err() {
            return String::new();
        }
    }
    format_systemtime(&st, locale)
}

pub(crate) fn format_systemtime(st: &SYSTEMTIME, locale: Option<&str>) -> String {
    let date = format_date(st, locale);
    let time = format_time(st, locale);
    match (date.is_empty(), time.is_empty()) {
        (true, true) => String::new(),
        (true, false) => time,
        (false, true) => date,
        (false, false) => format!("{date} {time}"),
    }
}

/// Blank for a folder. Otherwise kilobytes, rounded up, with the locale's grouping.
pub(crate) fn format_size(bytes: u64, folder: bool, locale: Option<&str>) -> String {
    if folder {
        return String::new();
    }
    let kb = if bytes == 0 { 0 } else { bytes.div_ceil(1024) };
    format!("{} KB", format_grouped(kb, locale))
}

#[cfg(test)]
pub(crate) fn kb_rounded_up(bytes: u64) -> u64 {
    if bytes == 0 { 0 } else { bytes.div_ceil(1024) }
}

fn format_date(st: &SYSTEMTIME, locale: Option<&str>) -> String {
    with_locale(locale, |name| {
        let n = unsafe { GetDateFormatEx(name, DATE_SHORTDATE, Some(st), PCWSTR::null(), None, PCWSTR::null()) };
        if n <= 1 {
            return String::new();
        }
        let mut buf = vec![0u16; n as usize];
        let wrote = unsafe { GetDateFormatEx(name, DATE_SHORTDATE, Some(st), PCWSTR::null(), Some(&mut buf), PCWSTR::null()) };
        take_text(&buf, wrote)
    })
}

fn format_time(st: &SYSTEMTIME, locale: Option<&str>) -> String {
    with_locale(locale, |name| {
        let n = unsafe { GetTimeFormatEx(name, TIME_NOSECONDS, Some(st), PCWSTR::null(), None) };
        if n <= 1 {
            return String::new();
        }
        let mut buf = vec![0u16; n as usize];
        let wrote = unsafe { GetTimeFormatEx(name, TIME_NOSECONDS, Some(st), PCWSTR::null(), Some(&mut buf)) };
        take_text(&buf, wrote)
    })
}

fn format_grouped(value: u64, locale: Option<&str>) -> String {
    let digits: Vec<u16> = value.to_string().encode_utf16().chain(std::iter::once(0)).collect();
    with_locale(locale, |name| {
        let mut dec = [b'.' as u16, 0];
        let mut thou = [b',' as u16, 0];
        let mut dec_buf = [0u16; 8];
        let mut thou_buf = [0u16; 8];
        unsafe {
            if GetLocaleInfoEx(name, LOCALE_SDECIMAL, Some(&mut dec_buf)) > 1 {
                dec = [dec_buf[0], 0];
            }
            if GetLocaleInfoEx(name, LOCALE_STHOUSAND, Some(&mut thou_buf)) > 1 {
                thou = [thou_buf[0], 0];
            }
        }
        let fmt = NUMBERFMTW {
            NumDigits: 0,
            LeadingZero: 1,
            Grouping: 3,
            lpDecimalSep: PWSTR(dec.as_mut_ptr()),
            lpThousandSep: PWSTR(thou.as_mut_ptr()),
            NegativeOrder: 1,
        };
        let n = unsafe { GetNumberFormatEx(name, 0, PCWSTR(digits.as_ptr()), Some(&fmt), None) };
        if n <= 1 {
            return value.to_string();
        }
        let mut buf = vec![0u16; n as usize];
        let wrote = unsafe { GetNumberFormatEx(name, 0, PCWSTR(digits.as_ptr()), Some(&fmt), Some(&mut buf)) };
        let text = take_text(&buf, wrote);
        if text.is_empty() { value.to_string() } else { text }
    })
}

fn with_locale<T>(locale: Option<&str>, f: impl FnOnce(PCWSTR) -> T) -> T {
    match locale {
        Some(name) => {
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            f(PCWSTR(wide.as_ptr()))
        }
        None => f(PCWSTR::null()),
    }
}

fn take_text(buf: &[u16], wrote: i32) -> String {
    if wrote <= 1 {
        return String::new();
    }
    let n = (wrote as usize).saturating_sub(1).min(buf.len());
    String::from_utf16_lossy(&buf[..n]).trim_end_matches('\0').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::SYSTEMTIME;

    fn stamp(year: u16, month: u16, day: u16, hour: u16, minute: u16) -> SYSTEMTIME {
        SYSTEMTIME { wYear: year, wMonth: month, wDay: day, wHour: hour, wMinute: minute, ..Default::default() }
    }

    #[test]
    fn en_us_short_date_and_time_and_kb_size() {
        let text = format_systemtime(&stamp(2020, 1, 2, 3, 4), Some("en-US"));
        assert_eq!(text, "1/2/2020 3:04 AM");
        assert_eq!(format_size(0, true, Some("en-US")), "");
        assert_eq!(format_size(0, false, Some("en-US")), "0 KB");
        assert_eq!(format_size(1, false, Some("en-US")), "1 KB");
        assert_eq!(format_size(1024, false, Some("en-US")), "1 KB");
        assert_eq!(format_size(1025, false, Some("en-US")), "2 KB");
        assert_eq!(format_size(1_048_576, false, Some("en-US")), "1,024 KB");
        assert_eq!(kb_rounded_up(0), 0);
        assert_eq!(kb_rounded_up(1025), 2);
    }
}
