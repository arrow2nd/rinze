use rmpv::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Hiragana,
    Katakana,
    HalfwidthKatakana,
    Ascii,
    FullwidthLatin,
}

impl Mode {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "hiragana" => Mode::Hiragana,
            "katakana" => Mode::Katakana,
            "halfwidth-katakana" => Mode::HalfwidthKatakana,
            "ascii" => Mode::Ascii,
            "fullwidth-latin" => Mode::FullwidthLatin,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateItem {
    pub label: char,
    pub word: String,
    pub annotation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidatePage {
    pub items: Vec<CandidateItem>,
    pub page: usize,
    pub pages: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PredictionItem {
    pub word: String,
    pub reading: String,
    pub annotation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Predictions {
    pub items: Vec<PredictionItem>,
    pub selected: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Minibuffer {
    pub prompt: String,
    pub text: String,
    pub preedit: String,
}

/// rinzed の応答。各項目の意味は docs/architecture/protocol.md にある。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub handled: bool,
    pub translating: bool,
    pub translation_preview: bool,
    pub drafting: bool,
    pub commit: String,
    pub preedit: String,
    pub annotation: Option<String>,
    pub candidates: Option<CandidatePage>,
    pub predictions: Option<Predictions>,
    pub minibuffer: Option<Minibuffer>,
    pub mode: Mode,
    pub passthrough: bool,
    pub version: u64,
}

fn take_string(value: Value, name: &str) -> Result<String, String> {
    match value {
        Value::Nil => Ok(String::new()),
        Value::String(s) => s.into_str().ok_or_else(|| format!("{name} が文字列でない")),
        _ => Err(format!("{name} が文字列でない")),
    }
}

fn take_opt_string(value: Value, name: &str) -> Result<Option<String>, String> {
    match value {
        Value::Nil => Ok(None),
        Value::String(s) => s
            .into_str()
            .map(Some)
            .ok_or_else(|| format!("{name} が文字列でない")),
        _ => Err(format!("{name} が文字列でない")),
    }
}

impl Response {
    pub(crate) fn parse(value: Value) -> Result<Self, String> {
        let Value::Map(entries) = value else {
            return Err("応答が map でない".into());
        };
        let mut translating = false;
        let mut translation_preview = false;
        let mut drafting = false;
        let mut handled = false;
        let mut commit = String::new();
        let mut preedit = String::new();
        let mut annotation = None;
        let mut candidates = None;
        let mut predictions = None;
        let mut minibuffer = None;
        let mut mode = None;
        let mut passthrough = false;
        let mut version = None;

        for (k, v) in entries {
            let Some(key) = k.as_str() else {
                continue;
            };
            match key {
                "drafting" => drafting = v.as_bool().unwrap_or(false),
                "translation_preview" => translation_preview = v.as_bool().unwrap_or(false),
                "translating" => translating = v.as_bool().unwrap_or(false),
                "handled" => handled = v.as_bool().unwrap_or(false),
                "commit" => commit = take_string(v, "commit")?,
                "preedit" => preedit = take_string(v, "preedit")?,
                "annotation" => annotation = take_opt_string(v, "annotation")?,
                "candidates" if !v.is_nil() => candidates = Some(CandidatePage::parse(v)?),
                "predictions" if !v.is_nil() => predictions = Some(Predictions::parse(v)?),
                "minibuffer" if !v.is_nil() => minibuffer = Some(Minibuffer::parse(v)?),
                "mode" => mode = v.as_str().and_then(Mode::parse),
                "passthrough" => passthrough = v.as_bool().unwrap_or(false),
                "version" => version = v.as_u64(),
                _ => {}
            }
        }
        Ok(Response {
            handled,
            translating,
            translation_preview,
            drafting,
            commit,
            preedit,
            annotation,
            candidates,
            predictions,
            minibuffer,
            mode: mode.ok_or("応答の mode が分からない")?,
            passthrough,
            version: version.ok_or("version が数でない")?,
        })
    }

    pub fn is_idle(&self) -> bool {
        self.preedit.is_empty()
            && self.candidates.is_none()
            && self.predictions.is_none()
            && self.minibuffer.is_none()
    }
}

impl Minibuffer {
    fn parse(value: Value) -> Result<Self, String> {
        let Value::Map(entries) = value else {
            return Err("minibuffer が map でない".into());
        };
        let mut prompt = String::new();
        let mut text = String::new();
        let mut preedit = String::new();
        for (k, v) in entries {
            match k.as_str() {
                Some("prompt") => prompt = take_string(v, "prompt")?,
                Some("text") => text = take_string(v, "text")?,
                Some("preedit") => preedit = take_string(v, "preedit")?,
                _ => {}
            }
        }
        Ok(Minibuffer {
            prompt,
            text,
            preedit,
        })
    }
}

impl CandidatePage {
    fn parse(value: Value) -> Result<Self, String> {
        let Value::Map(entries) = value else {
            return Err("candidates が map でない".into());
        };
        let mut items = None;
        let mut page = None;
        let mut pages = None;
        for (k, v) in entries {
            match k.as_str() {
                Some("items") => {
                    let Value::Array(arr) = v else {
                        return Err("candidates.items が配列でない".into());
                    };
                    items = Some(
                        arr.into_iter()
                            .map(parse_candidate_item)
                            .collect::<Result<Vec<_>, _>>()?,
                    );
                }
                Some("page") => page = v.as_u64().map(|n| n as usize),
                Some("pages") => pages = v.as_u64().map(|n| n as usize),
                _ => {}
            }
        }
        Ok(CandidatePage {
            items: items.ok_or("candidates.items が配列でない")?,
            page: page.ok_or("page が数でない")?,
            pages: pages.ok_or("pages が数でない")?,
        })
    }
}

fn parse_candidate_item(item: Value) -> Result<CandidateItem, String> {
    let Value::Array(elems) = item else {
        return Err("候補が配列でない".into());
    };
    let mut iter = elems.into_iter();
    let (Some(label), Some(word), annotation, None) =
        (iter.next(), iter.next(), iter.next(), iter.next())
    else {
        return Err("候補が [選択キー, 候補, 注釈?] でない".into());
    };
    let annotation = match annotation {
        None | Some(Value::Nil) => None,
        Some(Value::String(s)) => Some(s.into_str().ok_or("候補の注釈が文字列でない")?),
        Some(_) => return Err("候補の注釈が文字列でない".into()),
    };
    let mut chars = label.as_str().unwrap_or_default().chars();
    let (Some(label), None) = (chars.next(), chars.next()) else {
        return Err("候補の選択キーが 1 文字でない".into());
    };
    let Value::String(word) = word else {
        return Err("候補の選択キーが 1 文字でない".into());
    };
    let word = word.into_str().ok_or("候補の選択キーが 1 文字でない")?;
    Ok(CandidateItem {
        label,
        word,
        annotation,
    })
}

impl Predictions {
    fn parse(value: Value) -> Result<Self, String> {
        let Value::Map(entries) = value else {
            return Err("predictions が map でない".into());
        };
        let mut items = None;
        let mut selected = None;
        for (k, v) in entries {
            match k.as_str() {
                Some("items") => {
                    let Value::Array(arr) = v else {
                        return Err("predictions.items が配列でない".into());
                    };
                    items = Some(
                        arr.into_iter()
                            .map(parse_prediction_item)
                            .collect::<Result<Vec<_>, _>>()?,
                    );
                }
                Some("selected") if !v.is_nil() => {
                    selected = Some(v.as_u64().ok_or("predictions.selected が数でない")? as usize);
                }
                _ => {}
            }
        }
        Ok(Predictions {
            items: items.ok_or("predictions.items が配列でない")?,
            selected,
        })
    }
}

fn parse_prediction_item(item: Value) -> Result<PredictionItem, String> {
    let Value::Array(elems) = item else {
        return Err("予測候補が配列でない".into());
    };
    let mut iter = elems.into_iter();
    let (Some(word), Some(reading), annotation, None) =
        (iter.next(), iter.next(), iter.next(), iter.next())
    else {
        return Err("予測候補が [候補, 読み, 注釈?] でない".into());
    };
    let annotation = match annotation {
        None | Some(Value::Nil) => None,
        Some(Value::String(s)) => Some(s.into_str().ok_or("予測候補の注釈が文字列でない")?),
        Some(_) => return Err("予測候補の注釈が文字列でない".into()),
    };
    let (Value::String(word), Value::String(reading)) = (word, reading) else {
        return Err("予測候補の文字列が不正".into());
    };
    match (word.into_str(), reading.into_str()) {
        (Some(word), Some(reading)) => Ok(PredictionItem {
            word,
            reading,
            annotation,
        }),
        _ => Err("予測候補の文字列が不正".into()),
    }
}
