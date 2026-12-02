//! `Utils`: identifiers, sizes for humans, the server's IP, and PHP's date format.

use std::sync::OnceLock;

use laravel::time::Timestamp;

/// `Utils::shortMd5()`: the last `length` characters of the MD5 of `content`.
#[must_use]
pub fn short_md5(content: &str, length: usize) -> String {
    let hash = format!("{:x}", md5::compute(content.as_bytes()));
    let length = length.min(32);
    hash[32 - length..].to_owned()
}

/// `Utils::bytesForHumans()`.
#[must_use]
pub fn bytes_for_humans(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    const GB: u64 = 1024 * 1024 * 1024;
    #[allow(clippy::cast_precision_loss)]
    let value = bytes as f64;
    if bytes > GB {
        format!("{} GB", number_format(value / GB as f64))
    } else if bytes > MB {
        format!("{} MB", number_format(value / MB as f64))
    } else if bytes > KB {
        format!("{} KB", number_format(value / KB as f64))
    } else {
        format!("{bytes} bytes")
    }
}

/// PHP's `number_format($value, 2)`: two decimals and a `,` between thousands.
fn number_format(value: f64) -> String {
    let fixed = format!("{value:.2}");
    let (whole, decimals) = fixed.split_once('.').unwrap_or((&fixed, "00"));
    let mut grouped = String::new();
    for (position, digit) in whole.chars().enumerate() {
        if position > 0 && (whole.len() - position).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("{grouped}.{decimals}")
}

/// `Utils::getLocalIP()`: the address this server reaches the network from, which file and
/// folder identifiers include unless `exclude_ip_from_identifiers` is on.
pub fn local_ip() -> &'static str {
    static IP: OnceLock<String> = OnceLock::new();
    IP.get_or_init(|| {
        // Connecting a UDP socket sends nothing: it only picks the outgoing interface.
        std::net::UdpSocket::bind("0.0.0.0:0")
            .and_then(|socket| {
                socket.connect("8.8.8.8:80")?;
                socket.local_addr()
            })
            .map(|address| address.ip().to_string())
            .unwrap_or_default()
    })
}

/// Formats a moment with a PHP `date()` format, such as `Y-m-d H:i:s`, in a time zone:
/// `config('log-viewer.datetime_format')`.
#[must_use]
pub fn php_date(timestamp: Timestamp, time_zone: &laravel::time::tz::TimeZone, format: &str) -> String {
    let zoned = timestamp.to_zoned_datetime(time_zone.clone());
    let mut out = String::new();
    let mut escaped = false;
    for character in format.chars() {
        if escaped {
            out.push(character);
            escaped = false;
            continue;
        }
        let piece = match character {
            '\\' => {
                escaped = true;
                continue;
            }
            'd' => "%d",
            'D' => "%a",
            'j' => "%-d",
            'l' => "%A",
            'N' => "%u",
            'w' => "%w",
            'z' => "%-j",
            'F' => "%B",
            'm' => "%m",
            'M' => "%b",
            'n' => "%-m",
            'Y' => "%Y",
            'y' => "%y",
            'a' => "%P",
            'A' => "%p",
            'g' => "%-I",
            'G' => "%-H",
            'h' => "%I",
            'H' => "%H",
            'i' => "%M",
            's' => "%S",
            'u' => "%6f",
            'v' => "%3f",
            'e' => "%Q",
            'T' => "%Z",
            'O' => "%z",
            'P' => "%:z",
            'U' => "%s",
            '%' => "%%",
            other => {
                out.push(other);
                continue;
            }
        };
        out.push_str(&zoned.strftime(piece).to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes_for_humans() {
        assert_eq!(bytes_for_humans(512), "512 bytes");
        assert_eq!(bytes_for_humans(1536), "1.50 KB");
        assert_eq!(bytes_for_humans(5 * 1024 * 1024 + 1), "5.00 MB");
    }

    #[test]
    fn short_md5_takes_the_end_of_the_hash() {
        assert_eq!(short_md5("laravel.log", 8), "e3817022");
    }

    #[test]
    fn formats_php_dates() {
        let moment: Timestamp = "2022-08-25T11:16:17.125Z".parse().unwrap();
        let utc = laravel::time::tz::TimeZone::UTC;
        assert_eq!(php_date(moment, &utc, "Y-m-d H:i:s"), "2022-08-25 11:16:17");
        assert_eq!(php_date(moment, &utc, "d/M/Y \\a\\t H:i"), "25/Aug/2022 at 11:16");
    }
}
