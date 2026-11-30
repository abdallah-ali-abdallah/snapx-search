//! Curated, offline symbol and text-emoticon search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind { Symbol, Emoticon }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Item { pub value: &'static str, pub name: &'static str, pub aliases: &'static str, pub kind: Kind }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentItem { pub value: String, pub name: String, pub kind: String }
#[derive(Default)]
pub struct Recents { items: Vec<RecentItem> }
impl Recents {
    pub fn record(&mut self, kind: &str, value: &str, name: &str) {
        if value.is_empty() || !matches!(kind, "emoji" | "symbol" | "emoticon") { return; }
        self.items.retain(|item| item.value != value);
        self.items.insert(0, RecentItem { value: value.to_string(), name: name.to_string(), kind: kind.to_string() });
        self.items.truncate(20);
    }
    pub fn items(&self) -> &[RecentItem] { &self.items }
}

const SYMBOLS: &[(&str, &str, &str)] = &[
    ("←", "Left arrow", "arrow left back"), ("→", "Right arrow", "arrow right forward"),
    ("↑", "Up arrow", "arrow up"), ("↓", "Down arrow", "arrow down"), ("↔", "Left right arrow", "arrow both"),
    ("↵", "Return arrow", "enter return"), ("⇒", "Implies", "double right arrow implies"),
    ("✓", "Check mark", "check tick yes"), ("✗", "Cross mark", "cross x no"),
    ("★", "Black star", "star filled"), ("☆", "White star", "star outline"), ("•", "Bullet", "bullet dot"),
    ("…", "Ellipsis", "ellipsis dots"), ("—", "Em dash", "dash em"), ("–", "En dash", "dash en"),
    ("§", "Section sign", "section"), ("¶", "Pilcrow", "paragraph"), ("†", "Dagger", "dagger"),
    ("©", "Copyright", "copyright"), ("®", "Registered", "registered trademark"), ("™", "Trademark", "trademark"),
    ("°", "Degree", "degree temperature"), ("±", "Plus minus", "plus minus"), ("×", "Multiplication", "multiply times"),
    ("÷", "Division", "divide division"), ("≠", "Not equal", "unequal not equal"), ("≈", "Approximately equal", "approximate equals"),
    ("≤", "Less than or equal", "less equal"), ("≥", "Greater than or equal", "greater equal"), ("∞", "Infinity", "infinity"),
    ("√", "Square root", "root radical"), ("∑", "Summation", "sum sigma"), ("∫", "Integral", "integral calculus"),
    ("∂", "Partial derivative", "partial derivative"), ("∆", "Delta", "delta change"), ("π", "Pi", "pi greek"),
    ("α", "Alpha", "alpha greek"), ("β", "Beta", "beta greek"), ("γ", "Gamma", "gamma greek"),
    ("λ", "Lambda", "lambda greek"), ("μ", "Mu", "mu micro greek"), ("Ω", "Omega", "omega ohm greek"),
    ("€", "Euro", "euro currency"), ("£", "Pound", "pound sterling currency"), ("¥", "Yen", "yen yuan currency"),
    ("¢", "Cent", "cent currency"), ("₹", "Indian rupee", "rupee currency"), ("₿", "Bitcoin", "bitcoin currency"),
    ("«", "Left guillemet", "quote angle left"), ("»", "Right guillemet", "quote angle right"),
    ("“", "Left double quote", "quote opening"), ("”", "Right double quote", "quote closing"),
];
const EMOTICONS: &[(&str, &str, &str)] = &[
    (":)", "Smile", "happy smile"), (":D", "Big smile", "happy laugh grin"), (";)", "Wink", "wink"),
    (":(", "Sad", "sad frown"), (":'(", "Cry", "cry tears"), (":P", "Tongue", "tongue playful"),
    (":O", "Surprised", "surprised shocked"), ("¯\\_(ツ)_/¯", "Shrug", "shrug whatever"),
    ("(╯°□°)╯︵ ┻━┻", "Table flip", "table flip angry"), ("┬─┬ ノ( ゜-゜ノ)", "Table unflip", "table unflip restore"),
    ("(づ｡◕‿‿◕｡)づ", "Hug", "hug embrace"), ("(•_•)", "Neutral face", "neutral face"),
    ("(ง'̀-'́)ง", "Fighting", "fighting boxing"), ("<3", "Heart", "heart love"),
];

pub fn search(kind: Kind, query: &str, limit: usize) -> Vec<Item> {
    let query = query.trim().to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    let source = match kind { Kind::Symbol => SYMBOLS, Kind::Emoticon => EMOTICONS };
    let mut found: Vec<(u8, usize, Item)> = source.iter().enumerate().filter_map(|(index, &(value, name, aliases))| {
        let haystack = format!("{} {} {}", name.to_lowercase(), aliases, value.to_lowercase());
        if !words.iter().all(|word| haystack.contains(word)) { return None; }
        let rank = if query.is_empty() { 0 } else if value.to_lowercase() == query || name.eq_ignore_ascii_case(&query) { 3 } else if name.to_lowercase().starts_with(&query) { 2 } else { 1 };
        Some((rank, index, Item { value, name, aliases, kind }))
    }).collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found.into_iter().take(limit).map(|(_, _, item)| item).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finds_symbols_by_name_alias_and_glyph() {
        assert_eq!(search(Kind::Symbol, "arrow left", 5)[0].value, "←");
        assert_eq!(search(Kind::Symbol, "ohm", 5)[0].value, "Ω");
        assert_eq!(search(Kind::Symbol, "≠", 5)[0].name, "Not equal");
        assert!(search(Kind::Symbol, "zzzz", 5).is_empty());
    }
    #[test]
    fn browses_curated_emoticons_and_honors_limits() {
        assert_eq!(search(Kind::Emoticon, "shrug", 5)[0].value, "¯\\_(ツ)_/¯");
        assert_eq!(search(Kind::Emoticon, "TABLE FLIP", 5)[0].name, "Table flip");
        assert_eq!(search(Kind::Symbol, "", 7).len(), 7);
        assert!(search(Kind::Emoticon, "", 0).is_empty());
    }
    #[test]
    fn recents_are_bounded_deduplicated_and_session_local() {
        let mut recent = Recents::default();
        for n in 0..22 { recent.record("symbol", &format!("{n}"), "name"); }
        assert_eq!(recent.items().len(), 20);
        recent.record("symbol", "5", "five");
        assert_eq!(recent.items()[0].value, "5");
        assert_eq!(recent.items().iter().filter(|item| item.value == "5").count(), 1);
        recent.record("clipboard", "secret", "private");
        assert!(!recent.items().iter().any(|item| item.value == "secret"));
        assert!(Recents::default().items().is_empty());
    }
}
