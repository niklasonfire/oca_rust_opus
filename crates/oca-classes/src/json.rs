//! Syntax validation for JSON values carried in an AES70 `OcaString`.

/// Maximum array and object nesting of an accepted JSON value.
pub const MAX_JSON_DEPTH: usize = 64;

/// Checks a complete JSON value using bounded stack space.
///
/// Accepts scalar values, objects and arrays. Strings must contain valid Unicode,
/// including paired UTF-16 surrogate escapes. Numeric syntax is checked without
/// converting numbers to a machine type. The application defines the schema,
/// including numeric domains and the interpretation of object members.
#[must_use]
pub fn is_valid_json(value: &str) -> bool {
    let mut input = Json(value.as_bytes());
    input.value(0) && input.next().is_none()
}

struct Json<'a>(&'a [u8]);

impl Json<'_> {
    fn next(&mut self) -> Option<u8> {
        while let [b' ' | b'\t' | b'\n' | b'\r', rest @ ..] = self.0 {
            self.0 = rest;
        }
        self.0.first().copied()
    }

    fn take(&mut self, prefix: &[u8]) -> bool {
        if let Some(rest) = self.0.strip_prefix(prefix) {
            self.0 = rest;
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> bool {
        match self.next() {
            Some(b'n') => self.take(b"null"),
            Some(b't') => self.take(b"true"),
            Some(b'f') => self.take(b"false"),
            Some(b'"') => self.string(),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(b'[' | b'{') if depth < MAX_JSON_DEPTH => self.container(depth + 1),
            _ => false,
        }
    }

    fn container(&mut self, depth: usize) -> bool {
        let map = self.take(b"{");
        if !map {
            self.take(b"[");
        }
        let end: &[u8] = if map { b"}" } else { b"]" };
        self.next();
        if self.take(end) {
            return true;
        }
        loop {
            if map {
                if !self.string() {
                    return false;
                }
                self.next();
                if !self.take(b":") {
                    return false;
                }
            }
            if !self.value(depth) {
                return false;
            }
            self.next();
            if !self.take(b",") {
                return self.take(end);
            }
            self.next();
        }
    }

    fn string(&mut self) -> bool {
        if !self.take(b"\"") {
            return false;
        }
        while let Some((&byte, rest)) = self.0.split_first() {
            self.0 = rest;
            match byte {
                b'"' => return true,
                0..=0x1f => return false,
                b'\\' if !self.escape() => return false,
                _ => {}
            }
        }
        false
    }

    fn escape(&mut self) -> bool {
        let Some((&escape, rest)) = self.0.split_first() else {
            return false;
        };
        self.0 = rest;
        match escape {
            b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => true,
            b'u' => match self.hex_quad() {
                Some(0xd800..=0xdbff) => {
                    self.take(b"\\u") && matches!(self.hex_quad(), Some(0xdc00..=0xdfff))
                }
                Some(0xdc00..=0xdfff) | None => false,
                Some(_) => true,
            },
            _ => false,
        }
    }

    fn hex_quad(&mut self) -> Option<u16> {
        let (digits, rest) = self.0.split_at_checked(4)?;
        let value = digits.iter().try_fold(0u16, |n, &digit| {
            Some(n * 16 + u16::try_from(char::from(digit).to_digit(16)?).ok()?)
        })?;
        self.0 = rest;
        Some(value)
    }

    fn number(&mut self) -> bool {
        self.take(b"-");
        if !self.take(b"0") && !self.digits() {
            return false;
        }
        if self.take(b".") && !self.digits() {
            return false;
        }
        if self.take(b"e") || self.take(b"E") {
            if !self.take(b"+") {
                self.take(b"-");
            }
            return self.digits();
        }
        true
    }

    fn digits(&mut self) -> bool {
        let len = self
            .0
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        self.0 = &self.0[len..];
        len != 0
    }
}
