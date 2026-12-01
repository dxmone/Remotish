//! Inloggningsåtgärder: vänta på en text från servern och skicka
//! sedan ett svar. Ett tomt väntevillkor skickar direkt när sessionen är ansluten.

/// Kör stegen i ordning mot inkommande text.
#[derive(Debug, Clone, Default)]
pub struct LogonScript {
    steps: std::collections::VecDeque<(String, String)>,
    buffer: String,
}

impl LogonScript {
    pub fn new(steps: &[(String, String)]) -> Self {
        Self { steps: steps.iter().cloned().collect(), buffer: String::new() }
    }

    pub fn is_done(&self) -> bool {
        self.steps.is_empty()
    }

    /// Anropas när sessionen anslutits. Returnerar svar för steg utan väntevillkor.
    pub fn on_connected(&mut self) -> Vec<String> {
        self.drain_ready()
    }

    /// Anropas med text från servern. Returnerar de svar som ska skickas (med radslut).
    pub fn feed(&mut self, text: &str) -> Vec<String> {
        if self.steps.is_empty() {
            return Vec::new();
        }
        self.buffer.push_str(text);
        // Begränsa bufferten; väntetexter är korta.
        if self.buffer.len() > 8192 {
            let cut = self.buffer.len() - 4096;
            let cut = (cut..self.buffer.len()).find(|i| self.buffer.is_char_boundary(*i)).unwrap_or(0);
            self.buffer.drain(..cut);
        }
        self.drain_ready()
    }

    fn drain_ready(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        while let Some((expect, send)) = self.steps.front() {
            if expect.is_empty() {
                out.push(format!("{send}\r"));
                self.steps.pop_front();
                continue;
            }
            match self.buffer.find(expect.as_str()) {
                Some(pos) => {
                    out.push(format!("{send}\r"));
                    let end = pos + expect.len();
                    self.buffer.drain(..end);
                    self.steps.pop_front();
                }
                None => break,
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(s: &[(&str, &str)]) -> Vec<(String, String)> {
        s.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn expect_send_in_order_across_chunks() {
        let mut l = LogonScript::new(&steps(&[("", "terminal length 0"), ("Username:", "admin"), ("Password:", "x")]));
        assert_eq!(l.on_connected(), vec!["terminal length 0\r"]);
        assert!(l.feed("Welcome\r\nUser").is_empty());
        assert_eq!(l.feed("name: "), vec!["admin\r"]);
        // "Password:" före "Username:" i samma bit hanteras i ordning.
        assert_eq!(l.feed("Pass"), Vec::<String>::new());
        assert_eq!(l.feed("word:"), vec!["x\r"]);
        assert!(l.is_done());
        assert!(l.feed("Username:").is_empty(), "inga fler svar efter sista steget");
    }

    #[test]
    fn same_prompt_twice_needs_two_occurrences() {
        let mut l = LogonScript::new(&steps(&[("#", "show clock"), ("#", "show version")]));
        assert_eq!(l.feed("router#"), vec!["show clock\r"]);
        assert!(l.feed(" show clock\r\n12:00\r\n").is_empty());
        assert_eq!(l.feed("router#"), vec!["show version\r"]);
    }
}
