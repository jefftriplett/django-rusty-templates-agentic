//! Django's `lorem_ipsum` text. Random choices come from Python's `random`
//! module through the same calls Django makes, in the same order, so
//! `random.seed()` gives the text Django gives.

use std::borrow::Cow;

use pyo3::prelude::*;
use pyo3::types::PyRange;

static COMMON_P: &str = "Lorem ipsum dolor sit amet, consectetur adipisicing elit, sed do eiusmod \
tempor incididunt ut labore et dolore magna aliqua. Ut enim ad minim veniam, quis nostrud \
exercitation ullamco laboris nisi ut aliquip ex ea commodo consequat. Duis aute irure dolor in \
reprehenderit in voluptate velit esse cillum dolore eu fugiat nulla pariatur. Excepteur sint \
occaecat cupidatat non proident, sunt in culpa qui officia deserunt mollit anim id est laborum.";

static WORDS: [&str; 182] = [
    "exercitationem",
    "perferendis",
    "perspiciatis",
    "laborum",
    "eveniet",
    "sunt",
    "iure",
    "nam",
    "nobis",
    "eum",
    "cum",
    "officiis",
    "excepturi",
    "odio",
    "consectetur",
    "quasi",
    "aut",
    "quisquam",
    "vel",
    "eligendi",
    "itaque",
    "non",
    "odit",
    "tempore",
    "quaerat",
    "dignissimos",
    "facilis",
    "neque",
    "nihil",
    "expedita",
    "vitae",
    "vero",
    "ipsum",
    "nisi",
    "animi",
    "cumque",
    "pariatur",
    "velit",
    "modi",
    "natus",
    "iusto",
    "eaque",
    "sequi",
    "illo",
    "sed",
    "ex",
    "et",
    "voluptatibus",
    "tempora",
    "veritatis",
    "ratione",
    "assumenda",
    "incidunt",
    "nostrum",
    "placeat",
    "aliquid",
    "fuga",
    "provident",
    "praesentium",
    "rem",
    "necessitatibus",
    "suscipit",
    "adipisci",
    "quidem",
    "possimus",
    "voluptas",
    "debitis",
    "sint",
    "accusantium",
    "unde",
    "sapiente",
    "voluptate",
    "qui",
    "aspernatur",
    "laudantium",
    "soluta",
    "amet",
    "quo",
    "aliquam",
    "saepe",
    "culpa",
    "libero",
    "ipsa",
    "dicta",
    "reiciendis",
    "nesciunt",
    "doloribus",
    "autem",
    "impedit",
    "minima",
    "maiores",
    "repudiandae",
    "ipsam",
    "obcaecati",
    "ullam",
    "enim",
    "totam",
    "delectus",
    "ducimus",
    "quis",
    "voluptates",
    "dolores",
    "molestiae",
    "harum",
    "dolorem",
    "quia",
    "voluptatem",
    "molestias",
    "magni",
    "distinctio",
    "omnis",
    "illum",
    "dolorum",
    "voluptatum",
    "ea",
    "quas",
    "quam",
    "corporis",
    "quae",
    "blanditiis",
    "atque",
    "deserunt",
    "laboriosam",
    "earum",
    "consequuntur",
    "hic",
    "cupiditate",
    "quibusdam",
    "accusamus",
    "ut",
    "rerum",
    "error",
    "minus",
    "eius",
    "ab",
    "ad",
    "nemo",
    "fugit",
    "officia",
    "at",
    "in",
    "id",
    "quos",
    "reprehenderit",
    "numquam",
    "iste",
    "fugiat",
    "sit",
    "inventore",
    "beatae",
    "repellendus",
    "magnam",
    "recusandae",
    "quod",
    "explicabo",
    "doloremque",
    "aperiam",
    "consequatur",
    "asperiores",
    "commodi",
    "optio",
    "dolor",
    "labore",
    "temporibus",
    "repellat",
    "veniam",
    "architecto",
    "est",
    "esse",
    "mollitia",
    "nulla",
    "a",
    "similique",
    "eos",
    "alias",
    "dolore",
    "tenetur",
    "deleniti",
    "porro",
    "facere",
    "maxime",
    "corrupti",
];

pub static COMMON_WORDS: [&str; 19] = [
    "lorem",
    "ipsum",
    "dolor",
    "sit",
    "amet",
    "consectetur",
    "adipisicing",
    "elit",
    "sed",
    "do",
    "eiusmod",
    "tempor",
    "incididunt",
    "ut",
    "labore",
    "et",
    "dolore",
    "magna",
    "aliqua",
];

/// `random.randint(low, high)`.
fn randint(random: &Bound<'_, PyModule>, low: usize, high: usize) -> PyResult<usize> {
    random.call_method1("randint", (low, high))?.extract()
}

/// `random.sample(WORDS, count)`. Sampling the indexes draws the same random
/// numbers: the choice depends only on the two lengths.
fn sample_words(random: &Bound<'_, PyModule>, count: usize) -> PyResult<Vec<&'static str>> {
    let indexes = PyRange::new(random.py(), 0, WORDS.len().cast_signed())?;
    let sampled: Vec<usize> = random.call_method1("sample", (indexes, count))?.extract()?;
    Ok(sampled.into_iter().map(|index| WORDS[index]).collect())
}

fn sentence(random: &Bound<'_, PyModule>) -> PyResult<String> {
    let num_sections = randint(random, 1, 5)?;
    let mut sections = Vec::with_capacity(num_sections);
    for _ in 0..num_sections {
        let num_words = randint(random, 3, 12)?;
        sections.push(sample_words(random, num_words)?.join(" "));
    }
    let joined = sections.join(", ");
    let mut characters = joined.chars();
    let mut sentence = String::with_capacity(joined.len() + 1);
    if let Some(first) = characters.next() {
        sentence.extend(first.to_uppercase());
        sentence.push_str(characters.as_str());
    }
    let punctuation: String = random.call_method1("choice", ("?.",))?.extract()?;
    sentence.push_str(&punctuation);
    Ok(sentence)
}

fn paragraph(random: &Bound<'_, PyModule>) -> PyResult<String> {
    let num_sentences = randint(random, 1, 4)?;
    let mut sentences = Vec::with_capacity(num_sentences);
    for _ in 0..num_sentences {
        sentences.push(sentence(random)?);
    }
    Ok(sentences.join(" "))
}

pub fn paragraphs(py: Python<'_>, count: usize, common: bool) -> PyResult<Vec<Cow<'static, str>>> {
    let random = py.import("random")?;
    let mut paras = Vec::new();
    for i in 0..count {
        if common && i == 0 {
            paras.push(Cow::Borrowed(COMMON_P));
        } else {
            paras.push(Cow::Owned(paragraph(&random)?));
        }
    }
    Ok(paras)
}

pub fn words(py: Python<'_>, mut count: usize, common: bool) -> PyResult<String> {
    if common && count <= COMMON_WORDS.len() {
        return Ok(COMMON_WORDS[..count].join(" "));
    }
    let random = py.import("random")?;
    let mut word_list: Vec<&str> = Vec::new();
    if common {
        word_list.extend(&COMMON_WORDS);
        count -= word_list.len();
    }
    while count > 0 {
        let take = count.min(WORDS.len());
        word_list.extend(sample_words(&random, take)?);
        count -= take;
    }
    Ok(word_list.join(" "))
}
