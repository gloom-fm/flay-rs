//! Text formatting that matches Ruby's `to_s` for the values Flog prints.

/// Formats a float exactly as Ruby's `Float#to_s` does.
///
/// Ruby prints the shortest digit string that round-trips. It uses fixed
/// notation when `-4 < decpt <= 16` and the value has a fraction, or when
/// `0 < decpt <= 15` and the value is integral; otherwise `d.ddde+XX`.
pub fn float_to_s(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if value == 0.0 {
        return if value.is_sign_negative() { "-0.0" } else { "0.0" }.to_string();
    }

    // Rust's `{:e}` gives the shortest round-trip digits, e.g. "1.2345e6".
    let formatted = format!("{:e}", value.abs());
    let (mantissa, exponent) = formatted.split_once('e').expect("exponent form");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let exponent: i32 = exponent.parse().expect("exponent digits");
    let decpt = exponent + 1;
    let digit_count = digits.len() as i32;

    let mut out = String::new();
    if value < 0.0 {
        out.push('-');
    }

    let fixed_with_fraction = decpt > 0 && decpt < digit_count && decpt <= 16;
    let fixed_integral = decpt > 0 && decpt >= digit_count && decpt <= 15;

    if fixed_with_fraction || fixed_integral {
        if decpt >= digit_count {
            out.push_str(&digits);
            out.extend(std::iter::repeat_n('0', (decpt - digit_count) as usize));
            out.push_str(".0");
        } else {
            out.push_str(&digits[..decpt as usize]);
            out.push('.');
            out.push_str(&digits[decpt as usize..]);
        }
    } else if decpt <= 0 && decpt > -4 {
        out.push_str("0.");
        out.extend(std::iter::repeat_n('0', (-decpt) as usize));
        out.push_str(&digits);
    } else {
        out.push_str(&digits[..1]);
        out.push('.');
        if digit_count > 1 {
            out.push_str(&digits[1..]);
        } else {
            out.push('0');
        }
        out.push_str(&format!("e{:+03}", decpt - 1));
    }
    out
}

/// Formats an arbitrary-size integer given as little-endian base 2**32 limbs,
/// as Ruby's `Integer#to_s` does.
pub fn integer_to_s(negative: bool, limbs: &[u32]) -> String {
    let mut limbs: Vec<u32> = limbs.to_vec();
    while limbs.len() > 1 && *limbs.last().unwrap() == 0 {
        limbs.pop();
    }
    if limbs.iter().all(|limb| *limb == 0) {
        return "0".to_string();
    }

    // Repeated division by 10**9, most significant limb first.
    let mut chunks: Vec<u32> = Vec::new();
    while !limbs.iter().all(|limb| *limb == 0) {
        let mut remainder: u64 = 0;
        for limb in limbs.iter_mut().rev() {
            let current = (remainder << 32) | u64::from(*limb);
            *limb = (current / 1_000_000_000) as u32;
            remainder = current % 1_000_000_000;
        }
        chunks.push(remainder as u32);
        while limbs.len() > 1 && *limbs.last().unwrap() == 0 {
            limbs.pop();
        }
    }

    let mut out = String::new();
    if negative {
        out.push('-');
    }
    out.push_str(&chunks.last().unwrap().to_string());
    for chunk in chunks.iter().rev().skip(1) {
        out.push_str(&format!("{chunk:09}"));
    }
    out
}

/// `String#inspect` for a UTF-8 String.
pub fn string_inspect(string: &str) -> String {
    let mut inspected = String::from("\"");
    let mut chars = string.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => inspected.push_str("\\\""),
            '\\' => inspected.push_str("\\\\"),
            '\n' => inspected.push_str("\\n"),
            '\r' => inspected.push_str("\\r"),
            '\t' => inspected.push_str("\\t"),
            '\u{c}' => inspected.push_str("\\f"),
            '\u{b}' => inspected.push_str("\\v"),
            '\u{8}' => inspected.push_str("\\b"),
            '\u{7}' => inspected.push_str("\\a"),
            '\u{1b}' => inspected.push_str("\\e"),
            '#' if matches!(chars.peek(), Some('{' | '$' | '@')) => inspected.push_str("\\#"),
            c if c.is_control() && (c as u32) < 0x80 => inspected.push_str(&format!("\\x{:02X}", c as u32)),
            c if c.is_control() => inspected.push_str(&format!("\\u{:04X}", c as u32)),
            c => inspected.push(c),
        }
    }
    inspected.push('"');
    inspected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_to_s_matches_ruby() {
        assert_eq!(float_to_s(1.0), "1.0");
        assert_eq!(float_to_s(1.1), "1.1");
        assert_eq!(float_to_s(0.25), "0.25");
        assert_eq!(float_to_s(1.2000000000000002), "1.2000000000000002");
        assert_eq!(float_to_s(100.0), "100.0");
        assert_eq!(float_to_s(1e15), "1.0e+15");
        assert_eq!(float_to_s(1e14), "100000000000000.0");
        assert_eq!(float_to_s(1234567890123456.8), "1234567890123456.8");
        assert_eq!(float_to_s(0.00015000000000000001), "0.00015000000000000001");
        assert_eq!(float_to_s(1e16), "1.0e+16");
        assert_eq!(float_to_s(1.5e16), "1.5e+16");
        assert_eq!(float_to_s(9999999999999998.0), "9.999999999999998e+15");
        assert_eq!(float_to_s(0.0001), "0.0001");
        assert_eq!(float_to_s(0.00001), "1.0e-05");
        assert_eq!(float_to_s(0.000123), "0.000123");
        assert_eq!(float_to_s(-2.5), "-2.5");
        assert_eq!(float_to_s(0.0), "0.0");
    }

    #[test]
    fn integer_to_s_handles_bignums() {
        assert_eq!(integer_to_s(false, &[0]), "0");
        assert_eq!(integer_to_s(true, &[1]), "-1");
        assert_eq!(integer_to_s(false, &[0, 1]), "4294967296");
        assert_eq!(integer_to_s(false, &[0x3B9A_CA00]), "1000000000");
    }

    #[test]
    fn string_inspect_escapes_like_ruby() {
        assert_eq!(string_inspect("a\"b\\c\n#{x}#y\u{1}\u{85}é"), "\"a\\\"b\\\\c\\n\\#{x}#y\\x01\\u0085é\"");
    }

}
