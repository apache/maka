/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use maka_plugin_core::terminal::TerminalScreen;

const MAX_PROMPT_BYTES: usize = 240;

pub(super) fn detect_suspected_prompt(preview: &TerminalScreen) -> Option<String> {
    if preview.alternate_screen {
        return None;
    }
    let line = candidate_line(preview)?;
    if matches_prompt(line) {
        Some(line.to_owned())
    } else {
        None
    }
}

fn candidate_line(preview: &TerminalScreen) -> Option<&str> {
    let lines: Vec<&str> = preview.screen.split('\n').collect();
    let cursor_row = preview.cursor.y as usize;
    let primary = lines
        .get(cursor_row)
        .map(|line| line.trim())
        .filter(|line| !line.is_empty());
    let candidate = primary.or_else(|| {
        cursor_row
            .checked_sub(1)
            .and_then(|row| lines.get(row))
            .map(|line| line.trim())
            .filter(|line| !line.is_empty())
    })?;
    if candidate.len() > MAX_PROMPT_BYTES {
        return None;
    }
    Some(candidate)
}

fn matches_prompt(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let ends_prompt_punct =
        line.ends_with(':') || line.ends_with('：') || line.ends_with('?') || line.ends_with('？');
    if ends_prompt_punct && has_secret_keyword(&lower) {
        return true;
    }
    let trimmed = lower.trim_end_matches(['?', '？', ':', '：', ' ']);
    if has_yes_no_suffix(trimmed) {
        return true;
    }
    const EXPLICIT_PHRASES: &[&str] = &[
        "are you sure you want to continue connecting",
        "press enter to continue",
        "press return to continue",
        "press any key to continue",
        "hit enter to continue",
        "[sudo] password for",
        "enter passphrase for",
        "enter password",
        "enter pin",
        "按回车",
    ];
    EXPLICIT_PHRASES.iter().any(|phrase| lower.contains(phrase))
}

fn has_secret_keyword(lower: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "password",
        "passphrase",
        "passcode",
        "verification code",
        "one-time",
        "2fa",
        "otp",
        "authenticator",
        "security key",
        "secret key",
        "access token",
        "密码",
        "口令",
        "验证码",
    ];
    if KEYWORDS.iter().any(|kw| lower.contains(kw)) {
        return true;
    }
    has_word(lower, "pin")
}

fn has_word(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let end = abs + needle.len();
        let left_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = end;
    }
    false
}

fn has_yes_no_suffix(trimmed: &str) -> bool {
    const SUFFIXES: &[&str] = &[
        "(y/n)",
        "[y/n]",
        "(yes/no)",
        "[yes/no]",
        "(yes/no/[fingerprint])",
        "[y/n/a]",
        "[y/n/q]",
        "(y/n/a)",
        "[y/n/d]",
    ];
    SUFFIXES.iter().any(|suffix| trimmed.ends_with(suffix))
}

#[cfg(test)]
mod tests {
    use super::detect_suspected_prompt;
    use maka_plugin_core::terminal::{TerminalCursor, TerminalScreen, TerminalSize};

    fn screen(lines: &str, cursor_y: u16, alternate_screen: bool) -> TerminalScreen {
        let mut s = TerminalScreen::new(TerminalSize::new(80, 24).unwrap());
        s.screen = lines.to_owned();
        s.cursor = TerminalCursor {
            x: 0,
            y: cursor_y,
            visible: true,
        };
        s.alternate_screen = alternate_screen;
        s
    }

    #[test]
    fn matches_password_confirmation_and_ssh_prompts() {
        assert_eq!(
            detect_suspected_prompt(&screen("[sudo] password for alice:", 0, false)).as_deref(),
            Some("[sudo] password for alice:")
        );
        assert_eq!(
            detect_suspected_prompt(&screen("Proceed with installation? [Y/n]", 0, false))
                .as_deref(),
            Some("Proceed with installation? [Y/n]")
        );
        assert_eq!(
            detect_suspected_prompt(&screen(
                "Are you sure you want to continue connecting (yes/no/[fingerprint])?",
                0,
                false
            ))
            .as_deref(),
            Some("Are you sure you want to continue connecting (yes/no/[fingerprint])?")
        );
        assert_eq!(
            detect_suspected_prompt(&screen("请输入密码：", 0, false)).as_deref(),
            Some("请输入密码：")
        );
        assert_eq!(
            detect_suspected_prompt(&screen("Enter PIN:", 0, false)).as_deref(),
            Some("Enter PIN:")
        );
    }

    #[test]
    fn ignores_alt_screen_shell_prompts_and_normal_logs() {
        assert_eq!(detect_suspected_prompt(&screen("Password:", 0, true)), None);
        assert_eq!(
            detect_suspected_prompt(&screen("alice@host:~/repo$ ", 0, false)),
            None
        );
        assert_eq!(
            detect_suspected_prompt(&screen("Listening on http://127.0.0.1:3000", 0, false)),
            None
        );
        assert_eq!(
            detect_suspected_prompt(&screen("shipping:", 0, false)),
            None
        );
    }
}
