use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use opencode_kit::model::{
    Assistant, Attachment, Message, Part, ProseText, ToolPayload, ToolStatus, Transcript,
    base64_decode, set_user_created, set_user_files,
};
use serde_json::{Value, json};

use crate::gateway::text;

pub const MAX_IMAGE_BYTES: usize = 25 * 1024 * 1024;

pub fn from_snapshot(id: &str, snapshot: &Value, profile: Option<&Path>) -> Transcript {
    child_snapshot(id, snapshot, profile, false)
}

pub fn child_snapshot(
    id: &str,
    snapshot: &Value,
    profile: Option<&Path>,
    live: bool,
) -> Transcript {
    let raw = snapshot["messages"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let rows = snapshot["display_messages"]
        .as_array()
        .map_or(raw, Vec::as_slice);
    let raw_users: HashMap<_, _> = raw
        .iter()
        .filter(|row| row["role"] == "user")
        .filter_map(|row| Some((row["row_id"].as_i64()?, &row["content"])))
        .collect();
    let mut talk = Transcript::new(id.into(), Vec::new());
    let mut reply_at = 0;
    for row in rows {
        if matches!(text(row, "display_kind"), "hidden" | "internal")
            || row["display_metadata"]["model_only"] == true
        {
            continue;
        }
        // Gateway display snapshots use `text`; the raw transcript fallback uses `content`.
        let content = row["text"]
            .as_str()
            .map_or_else(|| Cow::Owned(message_text(&row["content"])), Cow::Borrowed);
        let at = row["timestamp"]
            .as_f64()
            .filter(|time| time.is_finite() && *time > 0.0)
            .map_or(0, |time| (time * 1000.0).round() as i64);
        match text(row, "role") {
            "user" if report_kind(row, &content).is_some() => {
                finish(&mut talk, reply_at);
                reply_at = 0;
            }
            "user"
                if row["display_kind"] == "steer"
                    || !content.trim_start().starts_with("[System:") =>
            {
                let steering = row["display_kind"] == "steer";
                let raw_content = row["row_id"]
                    .as_i64()
                    .and_then(|id| raw_users.get(&id).copied())
                    .unwrap_or(&row["content"]);
                let content = if steering {
                    steer_words(&content)
                        .or_else(|| row["api_content"].as_str().and_then(steer_words))
                        .unwrap_or(&content)
                } else {
                    &content
                };
                let (caption, attachments) = user_media(content, raw_content, profile);
                if !caption.is_empty() || !attachments.is_empty() {
                    finish(&mut talk, reply_at);
                    push_user(&mut talk, caption, steering, at);
                    reply_at = 0;
                    if let Some(Message::User { id, .. }) = talk.messages.last() {
                        set_user_files(id, attachments);
                    }
                }
            }
            "assistant" => {
                reply_at = reply_at.max(at);
                chunk(
                    &mut talk,
                    row["reasoning"]
                        .as_str()
                        .or_else(|| row["reasoning_content"].as_str())
                        .unwrap_or_default(),
                    true,
                    at,
                );
                chunk(&mut talk, &content, false, at);
                for call in row["tool_calls"].as_array().into_iter().flatten() {
                    let function = &call["function"];
                    let arguments = &function["arguments"];
                    let input = arguments
                        .as_str()
                        .and_then(|value| serde_json::from_str::<Value>(value).ok())
                        .unwrap_or_else(|| arguments.clone());
                    snapshot_tool(
                        &mut talk,
                        text(call, "id"),
                        text(function, "name"),
                        &input,
                        &Value::Null,
                        at,
                    );
                }
            }
            "tool" => {
                reply_at = reply_at.max(at);
                snapshot_tool(
                    &mut talk,
                    text(row, "tool_call_id"),
                    text(row, "name"),
                    &row["args"],
                    &json!(content),
                    at,
                );
            }
            "system" if row["row_kind"] == "compaction" => {
                finish(&mut talk, reply_at);
                chunk(
                    &mut talk,
                    &format!("**Context summary**\n\n{content}"),
                    false,
                    at,
                );
                finish(&mut talk, at);
            }
            _ => {}
        }
    }
    if !live {
        finish(&mut talk, reply_at);
    }
    talk
}

fn steer_words(value: &str) -> Option<&str> {
    let (_, marker) = value.split_once("[OUT-OF-BAND USER MESSAGE")?;
    let (_, body) = marker.split_once('\n')?;
    let words = body.rsplit_once("[/OUT-OF-BAND USER MESSAGE]")?.0.trim();
    (!words.is_empty()).then_some(words)
}

pub fn image_mime(extension: &str) -> Option<&'static str> {
    match extension.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

fn inline_image(uri: &str) -> Option<Attachment> {
    let (mime, data) = uri.strip_prefix("data:")?.split_once(";base64,")?;
    let extension = mime.strip_prefix("image/")?;
    if image_mime(extension)? != mime || data.len() > MAX_IMAGE_BYTES.div_ceil(3) * 4 {
        return None;
    }
    image_attachment(mime, format!("Image.{extension}"), base64_decode(data)?)
}

fn profile_image(path: &str, profile: &Path) -> Option<Attachment> {
    let path = Path::new(path);
    let mime = image_mime(path.extension()?.to_str()?)?;
    // Resolve only files inside this gateway profile's media roots, including the legacy cache.
    let root = ["images", "screenshots", "cache", "image_cache"]
        .into_iter()
        .map(|directory| profile.join(directory))
        .find(|root| path.starts_with(root))?;
    let root = root.canonicalize().ok()?;
    let path = path.canonicalize().ok()?;
    if !path.starts_with(root) || !path.is_file() {
        return None;
    }
    let name = path.file_name()?.to_string_lossy().into_owned();
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take((MAX_IMAGE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    image_attachment(mime, name, bytes)
}

fn image_attachment(mime: &str, name: String, bytes: Vec<u8>) -> Option<Attachment> {
    (bytes.len() <= MAX_IMAGE_BYTES && !bytes.is_empty()).then(|| Attachment {
        mime: mime.into(),
        name,
        bytes: bytes.into(),
        media: None,
    })
}

fn user_media(content: &str, raw: &Value, profile: Option<&Path>) -> (String, Vec<Attachment>) {
    let mut attachments = Vec::new();
    let mut caption = Vec::new();
    let mut has_reference = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("data:image/") {
            has_reference = true;
            if let Some(image) = inline_image(trimmed) {
                attachments.push(image);
            } else {
                caption.push("[Image attachment]");
            }
        } else if let Some(reference) = trimmed.strip_prefix("@image:") {
            has_reference = true;
            let path = reference.trim_matches(['`', '"', '\'']);
            if let Some(image) = profile.and_then(|home| profile_image(path, home)) {
                attachments.push(image);
            } else {
                caption.push("[Image attachment]");
            }
        } else {
            caption.push(line);
        }
    }
    if attachments.is_empty() {
        attachments.extend(raw.as_array().into_iter().flatten().filter_map(|part| {
            let url = &part["image_url"];
            inline_image(url.as_str().or_else(|| url["url"].as_str())?)
        }));
    }
    if !has_reference && attachments.is_empty() {
        return (content.to_owned(), attachments);
    }
    if !attachments.is_empty() {
        caption.retain(|line| {
            !matches!(
                line.trim(),
                "[Image attachment]" | "[image]" | "[screenshot]"
            )
        });
    }
    (caption.join("\n").trim_end().to_owned(), attachments)
}

fn message_text(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.into();
    }
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| match text(block, "type") {
            "text" => block["text"].as_str(),
            "image" | "image_url" => Some("[Image attachment]"),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn report_kind(row: &Value, body: &str) -> Option<&'static str> {
    match text(row, "display_kind") {
        "async_delegation_complete" => Some("Delegation"),
        "process_complete" => Some("Process"),
        "steer" => None,
        _ if body
            .trim_start()
            .lines()
            .next()
            .is_some_and(|line| line.starts_with("[ASYNC DELEGATION ") && line.ends_with(']')) =>
        {
            Some("Delegation")
        }
        _ => None,
    }
}

pub fn current_input(pending: &[Value], generation: Option<u64>) -> Option<String> {
    let entry = pending.iter().find(|entry| {
        entry["status"] == "started"
            && !matches!(text(entry, "display_kind"), "hidden" | "internal")
            && entry["display_metadata"]["model_only"] != true
            && entry["steering"] != true
            && entry["execution_generation"].as_u64() == generation
    })?;
    let text = message_text(&entry["text"]);
    (!text.is_empty() && report_kind(entry, &text).is_none()).then_some(text)
}

// Steering messages belong to the current turn, even though both use Message::User.
fn turn_input<'a>(session: &str, message: &'a Message) -> Option<&'a ProseText> {
    let Message::User { id, text } = message else {
        return None;
    };
    if id
        .strip_prefix(session)
        .is_some_and(|suffix| suffix.starts_with("-steer-"))
    {
        return None;
    }
    Some(text)
}

pub fn contains_current_input(talk: &Transcript, pending: &Value, generation: Option<u64>) -> bool {
    let Some(input) = pending
        .as_array()
        .and_then(|entries| current_input(entries, generation))
    else {
        return false;
    };
    talk.messages
        .iter()
        .rev()
        .find_map(|message| turn_input(&talk.session, message))
        .is_some_and(|text| text.eq_str(&input))
}

pub fn stream_user(talk: &mut Transcript, value: String, now: i64) {
    if matches!(talk.messages.last(), Some(Message::Assistant(reply)) if reply.completed.is_none())
    {
        // The gateway can stream text before its pending-input update arrives.
        let reply = talk.messages.pop();
        user(talk, value, now);
        talk.messages.extend(reply);
    } else {
        user(talk, value, now);
    }
}

pub fn complete(talk: &mut Transcript, data: &Value, now: i64) {
    let final_text = message_text(&data["text"]);
    if !final_text.is_empty() && data["response_reused"] != true {
        let reply = assistant(talk, now);
        let part = Part::Text {
            text: final_text.into(),
        };
        if let Some(index) = reply
            .parts
            .iter()
            .rposition(|part| matches!(part, Part::Text { .. }))
        {
            reply.parts.set(index, part);
        } else {
            reply.parts.push(part);
        }
    }
    finish(talk, now);
    for message in talk.messages.iter_mut().rev() {
        if turn_input(&talk.session, message).is_some() {
            break;
        }
        if let Message::Assistant(reply) = message {
            settle_tools(reply);
        }
    }
}

pub fn user(talk: &mut Transcript, value: String, now: i64) {
    finish(talk, now);
    push_user(talk, value, false, now);
}

pub fn steer(talk: &mut Transcript, value: String, now: i64) {
    if let Some(Message::Assistant(reply)) = talk.messages.last_mut()
        && reply.completed.is_none()
    {
        // The checkpoint ends before the steer. Tools already in flight can
        // still report their results to this checkpoint after it is visible.
        seal_reply(reply, now);
    }
    push_user(talk, value, true, now);
}

fn push_user(talk: &mut Transcript, value: String, steering: bool, at: i64) {
    let kind = if steering { "steer" } else { "user" };
    let id = format!("{}-{kind}-{}", talk.session, talk.messages.len());
    set_user_created(&id, at);
    talk.messages.push(Message::User {
        id,
        text: value.into(),
    });
}

pub fn finish(talk: &mut Transcript, now: i64) {
    if let Some(Message::Assistant(reply)) = talk.messages.last_mut() {
        seal_reply(reply, now);
        settle_tools(reply);
    }
}

fn seal_reply(reply: &mut Assistant, now: i64) {
    reply.completed = Some(now).into();
    reply.parts.update_each(|_, part| {
        if let Part::Reasoning { completed, .. } = part
            && completed.is_none()
        {
            *completed = Some(now).into();
            true
        } else {
            false
        }
    });
}

fn settle_tools(reply: &mut Assistant) {
    reply.parts.update_each(|_, part| {
        if let Part::Tool(tool) = part
            && matches!(tool.status, ToolStatus::Pending | ToolStatus::Running)
        {
            tool.status = ToolStatus::Error;
            true
        } else {
            false
        }
    });
}

fn assistant(talk: &mut Transcript, now: i64) -> &mut Assistant {
    if !matches!(talk.messages.last(), Some(Message::Assistant(a)) if a.completed.is_none()) {
        talk.messages.push(Message::Assistant(Assistant {
            id: format!("{}-reply-{}", talk.session, talk.messages.len()),
            created: now,
            ..Assistant::default()
        }));
    }
    let Some(Message::Assistant(reply)) = talk.messages.last_mut() else {
        unreachable!()
    };
    reply
}

pub fn chunk(talk: &mut Transcript, value: &str, thought: bool, now: i64) {
    if value.is_empty() {
        return;
    }
    let parts = &mut assistant(talk, now).parts;
    match parts.last() {
        Some(Part::Text { .. }) if !thought => {
            parts.update_last(|part| {
                if let Part::Text { text } = part {
                    text.push_str(value);
                }
            });
        }
        Some(Part::Reasoning { .. }) if thought => {
            parts.update_last(|part| {
                if let Part::Reasoning { text, .. } = part {
                    text.push_str(value);
                }
            });
        }
        _ if thought => parts.push(Part::Reasoning {
            text: value.into(),
            started: now,
            completed: Default::default(),
        }),
        _ => {
            parts.update_last(|part| {
                if let Part::Reasoning { completed, .. } = part {
                    *completed = Some(now).into();
                }
            });
            parts.push(Part::Text { text: value.into() });
        }
    }
}

fn running_tool_message(talk: &Transcript, id: &str) -> Option<usize> {
    for (index, message) in talk.messages.iter().enumerate().rev() {
        if turn_input(&talk.session, message).is_some() {
            break;
        }
        let Message::Assistant(reply) = message else {
            continue;
        };
        for part in reply.parts.iter() {
            if let Part::Tool(tool) = part
                && tool.id.as_ref() == id
                && matches!(tool.status, ToolStatus::Pending | ToolStatus::Running)
            {
                return Some(index);
            }
        }
    }
    None
}

pub fn tool_event(talk: &mut Transcript, data: &Value, completed: bool, now: i64) {
    let output = data
        .get("result_text")
        .filter(|value| !value.is_null())
        .unwrap_or(&data["result"]);
    let status = if !completed {
        ToolStatus::Running
    } else if output.get("error").is_some() {
        ToolStatus::Error
    } else {
        ToolStatus::Completed
    };
    let id = text(data, "tool_id");
    if id.is_empty() {
        return;
    }
    let current_tool = if completed {
        running_tool_message(talk, id)
    } else {
        None
    };
    let reply = if let Some(index) = current_tool {
        let Message::Assistant(reply) = &mut talk.messages[index] else {
            unreachable!();
        };
        reply
    } else {
        assistant(talk, now)
    };
    update_tool(reply, id, text(data, "name"), status, &data["args"], output);
}

fn snapshot_tool(
    talk: &mut Transcript,
    id: &str,
    title: &str,
    input: &Value,
    output: &Value,
    now: i64,
) {
    if id.is_empty() {
        return;
    }
    update_tool(
        assistant(talk, now),
        id,
        title,
        ToolStatus::Completed,
        input,
        output,
    );
}

fn update_tool(
    reply: &mut Assistant,
    id: &str,
    title: &str,
    status: ToolStatus,
    input: &Value,
    output: &Value,
) {
    let parts = &mut reply.parts;
    let index = parts
        .iter()
        .position(|part| matches!(part, Part::Tool(tool) if tool.id.as_ref() == id));
    let old = index.and_then(|index| match &parts[index] {
        Part::Tool(tool) => Some(tool),
        _ => None,
    });
    let title = (!title.is_empty())
        .then_some(title)
        .or_else(|| old.map(|tool| tool.name.as_ref()))
        .unwrap_or("Tool call");
    let input = (!input.is_null())
        .then(|| input.clone())
        .or_else(|| old.map(|tool| tool.payload.input()))
        .unwrap_or(Value::Null);
    let output = (!output.is_null())
        .then(|| {
            output
                .as_str()
                .map_or_else(|| output.to_string(), str::to_owned)
        })
        .or_else(|| old.and_then(|tool| tool.payload.output(&tool.status).map(Cow::into_owned)));
    let part = Part::tool(
        id,
        title,
        status,
        Vec::new(),
        ToolPayload::new(title, input, json!({ "output": output })),
    );
    if let Some(index) = index {
        parts.set(index, part);
    } else {
        parts.push(part);
    }
}
