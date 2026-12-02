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

type Map = [(Value, Value)];

fn field<'a>(map: &'a Map, name: &str) -> Option<&'a Value> {
    map.iter()
        .find(|(k, _)| k.as_str() == Some(name))
        .map(|(_, v)| v)
        .filter(|v| !v.is_nil())
}

fn string(map: &Map, name: &str) -> Result<String, String> {
    match field(map, name) {
        None => Ok(String::new()),
        Some(v) => v
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| format!("{name} が文字列でない")),
    }
}

fn number(map: &Map, name: &str) -> Result<u64, String> {
    field(map, name)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("{name} が数でない"))
}

fn flag(map: &Map, name: &str) -> bool {
    field(map, name).and_then(Value::as_bool).unwrap_or(false)
}

impl Response {
    pub(crate) fn parse(value: &Value) -> Result<Self, String> {
        let map = value.as_map().ok_or("応答が map でない")?;
        let mode = field(map, "mode")
            .and_then(Value::as_str)
            .and_then(Mode::parse)
            .ok_or("応答の mode が分からない")?;
        let candidates = match field(map, "candidates") {
            None => None,
            Some(c) => Some(CandidatePage::parse(
                c.as_map().ok_or("candidates が map でない")?,
            )?),
        };
        let predictions = match field(map, "predictions") {
            None => None,
            Some(p) => Some(Predictions::parse(
                p.as_map().ok_or("predictions が map でない")?,
            )?),
        };
        let minibuffer = match field(map, "minibuffer") {
            None => None,
            Some(m) => {
                let m = m.as_map().ok_or("minibuffer が map でない")?;
                Some(Minibuffer {
                    prompt: string(m, "prompt")?,
                    text: string(m, "text")?,
                    preedit: string(m, "preedit")?,
                })
            }
        };
        let annotation = match field(map, "annotation") {
            None => None,
            Some(v) => Some(
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| "annotation が文字列でない".to_string())?,
            ),
        };
        Ok(Response {
            handled: flag(map, "handled"),
            commit: string(map, "commit")?,
            preedit: string(map, "preedit")?,
            annotation,
            candidates,
            predictions,
            minibuffer,
            mode,
            passthrough: flag(map, "passthrough"),
            version: number(map, "version")?,
        })
    }

    pub fn is_idle(&self) -> bool {
        self.preedit.is_empty()
            && self.candidates.is_none()
            && self.predictions.is_none()
            && self.minibuffer.is_none()
    }
}

impl CandidatePage {
    fn parse(map: &Map) -> Result<Self, String> {
        let items = field(map, "items")
            .and_then(Value::as_array)
            .ok_or("candidates.items が配列でない")?
            .iter()
            .map(parse_candidate_item)
            .collect::<Result<_, _>>()?;
        Ok(CandidatePage {
            items,
            page: number(map, "page")? as usize,
            pages: number(map, "pages")? as usize,
        })
    }
}

fn parse_candidate_item(item: &Value) -> Result<CandidateItem, String> {
    let slice = item
        .as_array()
        .map(Vec::as_slice)
        .ok_or("候補が配列でない")?;
    let (label, word, annotation) = match slice {
        [label, word] => (label, word, None),
        [label, word, annotation] => {
            let annotation = if annotation.is_nil() {
                None
            } else {
                Some(
                    annotation
                        .as_str()
                        .ok_or("候補の注釈が文字列でない")?
                        .to_string(),
                )
            };
            (label, word, annotation)
        }
        _ => return Err("候補が [選択キー, 候補, 注釈?] でない".into()),
    };
    let mut chars = label.as_str().unwrap_or_default().chars();
    match (chars.next(), chars.next(), word.as_str()) {
        (Some(label), None, Some(word)) => Ok(CandidateItem {
            label,
            word: word.to_string(),
            annotation,
        }),
        _ => Err("候補の選択キーが 1 文字でない".into()),
    }
}

impl Predictions {
    fn parse(map: &Map) -> Result<Self, String> {
        let items = field(map, "items")
            .and_then(Value::as_array)
            .ok_or("predictions.items が配列でない")?
            .iter()
            .map(parse_prediction_item)
            .collect::<Result<_, _>>()?;
        let selected = match field(map, "selected") {
            None => None,
            Some(v) => Some(v.as_u64().ok_or("predictions.selected が数でない")? as usize),
        };
        Ok(Predictions { items, selected })
    }
}

fn parse_prediction_item(item: &Value) -> Result<PredictionItem, String> {
    let slice = item
        .as_array()
        .map(Vec::as_slice)
        .ok_or("予測候補が配列でない")?;
    let (word, reading, annotation) = match slice {
        [word, reading] => (word, reading, None),
        [word, reading, annotation] => {
            let annotation = if annotation.is_nil() {
                None
            } else {
                Some(
                    annotation
                        .as_str()
                        .ok_or("予測候補の注釈が文字列でない")?
                        .to_string(),
                )
            };
            (word, reading, annotation)
        }
        _ => return Err("予測候補が [候補, 読み, 注釈?] でない".into()),
    };
    match (word.as_str(), reading.as_str()) {
        (Some(word), Some(reading)) => Ok(PredictionItem {
            word: word.to_string(),
            reading: reading.to_string(),
            annotation,
        }),
        _ => Err("予測候補の文字列が不正".into()),
    }
}
