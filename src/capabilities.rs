use crate::model::Capabilities;

/// Only inspect the balanced vcp(...) section. Numbers in model names or other
/// capability sections must never accidentally enable a state-changing command.
pub fn parse(input: &str) -> Capabilities {
    let input = input.to_ascii_lowercase();
    let Some(start) = input.find("vcp(") else {
        return Capabilities::default();
    };
    let mut chars = input[start + 4..].chars().peekable();
    let mut result = Capabilities::default();
    while let Some(c) = chars.peek().copied() {
        if c == ')' {
            break;
        }
        if !c.is_ascii_hexdigit() {
            chars.next();
            continue;
        }
        let mut token = String::new();
        while chars.peek().is_some_and(char::is_ascii_hexdigit) {
            token.push(chars.next().unwrap());
        }
        let feature = u32::from_str_radix(&token, 16).ok();
        match feature {
            Some(0x10) => result.brightness = true,
            Some(0x12) => result.contrast = true,
            Some(0xd6) => result.power = true,
            _ => {}
        }
        while chars.peek().is_some_and(char::is_ascii_whitespace) {
            chars.next();
        }
        if chars.peek() == Some(&'(') {
            chars.next();
            let mut depth = 1;
            let mut values = String::new();
            for value in chars.by_ref() {
                match value {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ if depth == 1 => values.push(value),
                    _ => {}
                }
            }
            if feature == Some(0xd6) {
                result.power_off_values = values
                    .split_whitespace()
                    .filter_map(|v| u32::from_str_radix(v, 16).ok())
                    .filter(|v| matches!(v, 4 | 5))
                    .collect();
            }
        }
    }
    result
}
