use serde_json::Value;

pub(super) fn message_text(message_type: &str, content: &Value) -> Option<String> {
    let text = match message_type {
        "text" => content.get("text")?.as_str()?.trim().to_owned(),
        "post" => rich_text(content)?,
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

fn post_body(content: &Value) -> Option<&Value> {
    fn has_paragraphs(value: &Value) -> bool {
        value.get("content").is_some_and(Value::is_array)
    }
    if has_paragraphs(content) {
        Some(content)
    } else {
        // Incoming posts can be flattened by the platform or wrapped by
        // locale. Prefer Chinese on this channel, then an available locale.
        content
            .get("zh_cn")
            .filter(|value| has_paragraphs(value))
            .or_else(|| {
                content
                    .as_object()?
                    .values()
                    .find(|value| has_paragraphs(value))
            })
    }
}

pub(super) fn post_image_keys(content: &Value) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some(paragraphs) = post_body(content)
        .and_then(|post| post.get("content"))
        .and_then(Value::as_array)
    {
        for element in paragraphs.iter().filter_map(Value::as_array).flatten() {
            if element.get("tag").and_then(Value::as_str) != Some("img") {
                continue;
            }
            let Some(key) = element.get("image_key").and_then(Value::as_str) else {
                continue;
            };
            if !key.starts_with("img_")
                || key.len() > 256
                || !key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            {
                continue;
            }
            if !keys.iter().any(|existing| existing == key) {
                keys.push(key.to_owned());
                if keys.len() == 8 {
                    break;
                }
            }
        }
    }
    keys
}

fn rich_text(content: &Value) -> Option<String> {
    let post = post_body(content)?;
    let mut paragraphs = Vec::new();
    if let Some(title) = post.get("title").and_then(Value::as_str) {
        let title = title.trim();
        if !title.is_empty() {
            paragraphs.push(title.to_owned());
        }
    }
    for elements in post
        .get("content")?
        .as_array()?
        .iter()
        .filter_map(Value::as_array)
    {
        let mut paragraph = String::new();
        for element in elements {
            append_element(&mut paragraph, element);
        }
        if !paragraph.trim().is_empty() {
            paragraphs.push(paragraph.trim().to_owned());
        }
    }
    Some(paragraphs.join("\n"))
}

fn append_element(paragraph: &mut String, element: &Value) {
    let text = element.get("text").and_then(Value::as_str).unwrap_or("");
    match element.get("tag").and_then(Value::as_str) {
        Some("text" | "md" | "code_block") => paragraph.push_str(text),
        Some("a") => {
            paragraph.push_str(text);
            let href = element.get("href").and_then(Value::as_str).unwrap_or("");
            if href != text && (href.starts_with("https://") || href.starts_with("http://")) {
                if text.is_empty() {
                    paragraph.push_str(href);
                } else {
                    paragraph.push_str(" (");
                    paragraph.push_str(href);
                    paragraph.push(')');
                }
            }
        }
        Some("at") => {
            if let Some(name) = element.get("user_name").and_then(Value::as_str) {
                paragraph.push('@');
                paragraph.push_str(name);
            }
        }
        _ => {}
    }
}
