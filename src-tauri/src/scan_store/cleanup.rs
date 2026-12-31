//! Common space users that are usually safe to clear. The rules below are the
//! one list documented in docs/cleanup.md: each matches exact path patterns
//! under shared storage, using only what the scan already holds. Nothing is
//! deleted here; the view sends chosen items to the reviewed bulk delete.

use super::{json, Catalog, NodeSummary};
use crate::scan_stream::{Kind, Node, UNKNOWN_TIME};
use serde::Serialize;
use std::cmp::Reverse;

/// Items listed per rule, largest first. Counts and sizes cover every match.
pub const MAX_CLEANUP_ITEMS: usize = 50;
/// An installer in Download counts as old once unchanged this long.
pub const OLD_APK_DAYS: i64 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Rule {
    WhatsappSent,
    TelegramMedia,
    Thumbnails,
    Trashed,
    OldApk,
}

impl Rule {
    const ALL: [Rule; 5] = [
        Rule::WhatsappSent,
        Rule::TelegramMedia,
        Rule::Thumbnails,
        Rule::Trashed,
        Rule::OldApk,
    ];
    fn title(self) -> &'static str {
        match self {
            Rule::WhatsappSent => "WhatsApp sent media",
            Rule::TelegramMedia => "Telegram downloads",
            Rule::Thumbnails => "Gallery thumbnails",
            Rule::Trashed => "Android trash",
            Rule::OldApk => "Old app installers",
        }
    }
    fn reason(self) -> &'static str {
        match self {
            Rule::WhatsappSent => "Copies WhatsApp keeps of media you sent. The originals usually stay in your gallery or folders.",
            Rule::TelegramMedia => "Media Telegram saved from your chats. You can download it again from the chat while the chat still has it.",
            Rule::Thumbnails => "Small previews of your photos. Android rebuilds them when it needs them.",
            Rule::Trashed => "Files you deleted. Android keeps them for 30 days, then removes them for good.",
            Rule::OldApk => "App installers in Download, unchanged for over 30 days. An installed app does not need its installer.",
        }
    }
}

/// Path components below the shared-storage base, for any scan root that
/// reaches it: /sdcard, /storage/emulated/N, /storage/self/primary or
/// /data/media/N. Anything else is not shared storage and matches no rule.
pub(super) fn shared_relative<'a, 'b>(parts: &'b [&'a str]) -> Option<&'b [&'a str]> {
    let numeric = |value: &str| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit());
    match parts {
        ["sdcard", rest @ ..] => Some(rest),
        ["storage", "self", "primary", rest @ ..] => Some(rest),
        ["storage", "emulated", user, rest @ ..] | ["data", "media", user, rest @ ..] if numeric(user) => Some(rest),
        _ => None,
    }
}

/// `WhatsApp/Media/WhatsApp <kind>/Sent`, in the legacy top-level location
/// or under Android/media, for WhatsApp and WhatsApp Business.
fn whatsapp_sent(rel: &[&str]) -> bool {
    let (package, rest) = match rel {
        ["Android", "media", package, rest @ ..] => (Some(*package), rest),
        ["Android", ..] => return false,
        rest => (None, rest),
    };
    let [folder, "Media", kind, "Sent"] = rest else { return false };
    let app_matches = match *folder {
        "WhatsApp" => matches!(package, None | Some("com.whatsapp")),
        "WhatsApp Business" => matches!(package, None | Some("com.whatsapp.w4b")),
        _ => false,
    };
    app_matches && kind.strip_prefix(folder).is_some_and(|tail| tail.len() > 1 && tail.starts_with(' '))
}

/// `Telegram/Telegram <Images|Video|Audio|Documents>` at the top level, under
/// Android/media or under the app's Android/data files folder.
fn telegram_media(rel: &[&str]) -> bool {
    let rest = match rel {
        ["Android", "media", "org.telegram.messenger", rest @ ..] => rest,
        ["Android", "data", "org.telegram.messenger", "files", rest @ ..] => rest,
        ["Android", ..] => return false,
        rest => rest,
    };
    matches!(rest, ["Telegram", "Telegram Images" | "Telegram Video" | "Telegram Audio" | "Telegram Documents"])
}

fn is_apk(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() > 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".apk")
}

fn classify(rel: &[&str], node: &Node, apk_cutoff: i64) -> Option<Rule> {
    let name = *rel.last()?;
    match node.kind {
        Kind::Directory if rel == ["DCIM", ".thumbnails"] => Some(Rule::Thumbnails),
        Kind::Directory if whatsapp_sent(rel) => Some(Rule::WhatsappSent),
        Kind::Directory if telegram_media(rel) => Some(Rule::TelegramMedia),
        Kind::File if name.len() > ".trashed-".len() && name.starts_with(".trashed-") => Some(Rule::Trashed),
        Kind::File if rel.len() >= 2 && rel[0] == "Download" && is_apk(name)
            && node.mtime != UNKNOWN_TIME && node.mtime <= apk_cutoff => Some(Rule::OldApk),
        _ => None,
    }
}

#[derive(Default)]
struct Matches {
    count: u64,
    size: u64,
    ids: Vec<(Reverse<u64>, u32)>,
}

impl Catalog {
    /// Whether `id` itself or any ancestor below shared storage matches a
    /// Safe to clear rule (using the same `counted` and `size` conditions as
    /// `cleanup_json`).
    pub(super) fn is_cleanup_candidate(&self, id: u32, apk_cutoff: i64) -> bool {
        let path = self.path(id);
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        let Some(rel) = shared_relative(&parts) else {
            return false;
        };
        let mut current = id;
        let mut depth = rel.len();
        while depth >= 1 {
            let node = &self.response.nodes[current as usize];
            if node.counted && node.size > 0 && classify(&rel[..depth], node, apk_cutoff).is_some() {
                return true;
            }
            if current == 0 {
                break;
            }
            current = node.parent;
            depth -= 1;
        }
        false
    }

    /// Every live, counted, nonzero entry matching a rule. A matching folder
    /// is listed whole and never searched inside, so no item lies within
    /// another and each byte is counted once.
    pub fn cleanup_json(&self, generation: &str, revision: u32) -> Result<String, String> {
        self.scope(generation, revision)?;
        let apk_cutoff = self.scanned_at.saturating_sub(OLD_APK_DAYS * 86_400);
        let mut found: [Matches; 5] = Default::default();
        let mut parts: Vec<&str> = self.response.root.split('/').filter(|part| !part.is_empty()).collect();
        // Each directory iterator past the root's has its name on `parts`.
        let mut pending = vec![self.children.get(0).iter()];
        while let Some(children) = pending.last_mut() {
            let Some(&id) = children.next() else {
                pending.pop();
                if !pending.is_empty() {
                    parts.pop();
                }
                continue;
            };
            let node = &self.response.nodes[id as usize];
            parts.push(&node.name);
            let rule = (node.counted && node.size > 0)
                .then(|| shared_relative(&parts).and_then(|rel| classify(rel, node, apk_cutoff)))
                .flatten();
            if let Some(rule) = rule {
                let matches = &mut found[rule as usize];
                matches.count += 1;
                matches.size = matches.size.checked_add(node.size).ok_or("Cleanup byte count overflow")?;
                matches.ids.push((Reverse(node.size), id));
                parts.pop();
            } else if node.kind == Kind::Directory {
                pending.push(self.children.get(id).iter());
            } else {
                parts.pop();
            }
        }
        #[derive(Serialize)]
        struct Item<'a> {
            node: NodeSummary<'a>,
            path: String,
        }
        #[derive(Serialize)]
        struct Group<'a> {
            rule: Rule,
            title: &'static str,
            reason: &'static str,
            count: u64,
            size: u64,
            items: Vec<Item<'a>>,
        }
        #[derive(Serialize)]
        struct Cleanup<'a> {
            generation: &'a str,
            revision: u32,
            total_size: u64,
            groups: Vec<Group<'a>>,
        }
        let groups = Rule::ALL.into_iter().zip(found).map(|(rule, mut matches)| {
            matches.ids.sort_unstable();
            matches.ids.truncate(MAX_CLEANUP_ITEMS);
            Group {
                rule,
                title: rule.title(),
                reason: rule.reason(),
                count: matches.count,
                size: matches.size,
                items: matches.ids.into_iter().map(|(_, id)| Item { node: self.summary_node(id), path: self.path(id) }).collect(),
            }
        }).collect();
        json(&Cleanup {
            generation: &self.generation,
            revision: self.revision,
            total_size: self.response.total_size,
            groups,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan_store::finish_delete;
    use crate::scan_stream::{self, Response};
    use serde_json::{json, Value};
    use std::collections::BTreeMap;

    const DAY: i64 = 86_400;

    fn now() -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
    }

    fn frame(kind: &str, data: Value) -> Vec<u8> {
        let data = serde_json::to_vec(&json!({"type":kind,"data":data})).unwrap();
        let mut bytes = (data.len() as u32).to_be_bytes().to_vec();
        bytes.extend(data);
        bytes
    }

    /// A scan of `root` holding files at `leaves` (path, size, age in days;
    /// `None` for an unknown time), with every parent folder in between.
    fn scan(root: &str, leaves: &[(&str, u64, Option<i64>)]) -> Catalog {
        let mut paths: BTreeMap<String, (&str, u64, Option<i64>)> = BTreeMap::new();
        for &(path, size, age) in leaves {
            let mut parent = path;
            while let Some((prefix, _)) = parent.rsplit_once('/') {
                paths.entry(prefix.to_string()).or_insert(("directory", 0, Some(1)));
                parent = prefix;
            }
            paths.insert(path.to_string(), ("file", size, age));
        }
        let root_name = root.rsplit('/').next().filter(|name| !name.is_empty()).unwrap_or("/");
        let total: u64 = leaves.iter().map(|leaf| leaf.1).sum();
        let mut entries = vec![json!({"id":0,"parent":null,"name":root_name,"kind":"directory","size":0,"mtime":now(),"mtime_nsec":0,"dev":1,"ino":1,"counted":true})];
        let mut ids = BTreeMap::from([(String::new(), 0)]);
        for (path, &(kind, size, age)) in &paths {
            let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
            let id = entries.len();
            let mut entry = json!({"id":id,"parent":ids[parent],"name":name,"kind":kind,"size":size,"mtime":now(),"mtime_nsec":0,"dev":1,"ino":id as u64 + 1,"counted":true});
            if let Some(days) = age {
                entry["mtime"] = json!(now() - days * DAY);
            }
            entries.push(entry);
            ids.insert(path.clone(), id);
        }
        let mut bytes = frame("started", json!({"stream_version":2,"root":root,"identity":true,"read_only":false}));
        for batch in entries.chunks(128) {
            bytes.extend(frame("entries", json!({"entries":batch})));
        }
        let files = leaves.len();
        let dirs = entries.len() - files;
        bytes.extend(frame("done", json!({"total_files":files,"total_dirs":dirs,"total_size":total,
            "errors":0,"skipped":0,"scan_time_ms":1,"scan_threads":1,"serialize_ms":0,"send_ms":0,"bytes_sent":bytes.len(),
            "unreadable_directories":{"ids":[],"omitted":0}})));
        let response: Response = scan_stream::read_checked(&mut std::io::Cursor::new(bytes), false, true, |_| Ok(())).unwrap();
        Catalog::new(response, "generation-a".into())
    }

    fn cleanup(store: &Catalog, revision: u32) -> Value {
        serde_json::from_str(&store.cleanup_json("generation-a", revision).unwrap()).unwrap()
    }

    /// Paths listed per rule, in response order.
    fn listed(page: &Value) -> BTreeMap<String, Vec<String>> {
        page["groups"].as_array().unwrap().iter().map(|group| (
            group["rule"].as_str().unwrap().to_string(),
            group["items"].as_array().unwrap().iter().map(|item| item["path"].as_str().unwrap().to_string()).collect(),
        )).collect()
    }

    const MATCHING: &[(&str, u64, Option<i64>)] = &[
        ("WhatsApp/Media/WhatsApp Images/Sent/a.jpg", 10, Some(1)),
        ("Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Video/Sent/b.mp4", 20, Some(1)),
        ("Android/media/com.whatsapp.w4b/WhatsApp Business/Media/WhatsApp Business Documents/Sent/c.pdf", 5, Some(1)),
        ("Telegram/Telegram Images/d.jpg", 7, Some(1)),
        ("Android/media/org.telegram.messenger/Telegram/Telegram Video/e.mp4", 30, Some(1)),
        ("Android/data/org.telegram.messenger/files/Telegram/Telegram Documents/f.zip", 8, Some(1)),
        ("DCIM/.thumbnails/1.jpg", 4, Some(1)),
        ("DCIM/Camera/.trashed-1700000000-IMG_1.jpg", 9, Some(1)),
        ("Download/old.apk", 50, Some(31)),
        ("Download/apps/OLDER.APK", 60, Some(400)),
    ];

    const LOOKALIKES: &[(&str, u64, Option<i64>)] = &[
        ("WhatsApp/Media/Sent/x.jpg", 1, Some(1)),
        ("WhatsApp/Media/Other Images/Sent/x.jpg", 1, Some(1)),
        ("WhatsApp/Media/WhatsApp Images/Sent2/x.jpg", 1, Some(1)),
        ("Android/media/com.example/WhatsApp/Media/WhatsApp Images/Sent/x.jpg", 1, Some(1)),
        ("Android/media/com.whatsapp/WhatsApp Business/Media/WhatsApp Business Images/Sent/x.jpg", 1, Some(1)),
        ("Backup/WhatsApp/Media/WhatsApp Images/Sent/x.jpg", 1, Some(1)),
        ("Documents/Telegram/Telegram Images/x.jpg", 1, Some(1)),
        ("Telegram/Telegram Stickers/x.webp", 1, Some(1)),
        ("Android/media/org.example/Telegram/Telegram Images/x.jpg", 1, Some(1)),
        ("DCIM/Camera/.thumbnails/x.jpg", 1, Some(1)),
        ("Pictures/.trashed/x.jpg", 1, Some(1)),
        ("Pictures/.trashed-", 1, Some(1)),
        ("Documents/old.apk", 1, Some(90)),
        ("Download/new.apk", 1, Some(2)),
        ("Download/unknown.apk", 1, None),
        ("Download/.apk", 1, Some(90)),
        ("Download/notes.apk.txt", 1, Some(90)),
    ];

    #[test]
    fn rules_match_exact_paths_and_skip_lookalikes() {
        let leaves: Vec<_> = MATCHING.iter().chain(LOOKALIKES).copied().collect();
        let store = scan("/sdcard", &leaves);
        let page = cleanup(&store, 0);
        let expected: BTreeMap<String, Vec<String>> = [
            ("whatsapp_sent", vec![
                "/sdcard/Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Video/Sent",
                "/sdcard/WhatsApp/Media/WhatsApp Images/Sent",
                "/sdcard/Android/media/com.whatsapp.w4b/WhatsApp Business/Media/WhatsApp Business Documents/Sent",
            ]),
            ("telegram_media", vec![
                "/sdcard/Android/media/org.telegram.messenger/Telegram/Telegram Video",
                "/sdcard/Android/data/org.telegram.messenger/files/Telegram/Telegram Documents",
                "/sdcard/Telegram/Telegram Images",
            ]),
            ("thumbnails", vec!["/sdcard/DCIM/.thumbnails"]),
            ("trashed", vec!["/sdcard/DCIM/Camera/.trashed-1700000000-IMG_1.jpg"]),
            ("old_apk", vec!["/sdcard/Download/apps/OLDER.APK", "/sdcard/Download/old.apk"]),
        ].into_iter().map(|(rule, paths)| (rule.to_string(), paths.into_iter().map(String::from).collect())).collect();
        assert_eq!(listed(&page), expected);
        let groups = page["groups"].as_array().unwrap();
        let sizes: Vec<_> = groups.iter().map(|group| (group["count"].as_u64().unwrap(), group["size"].as_u64().unwrap())).collect();
        assert_eq!(sizes, [(3, 35), (3, 45), (1, 4), (1, 9), (2, 110)]);
        for group in groups {
            assert!(!group["title"].as_str().unwrap().is_empty());
            assert!(!group["reason"].as_str().unwrap().is_empty());
            for item in group["items"].as_array().unwrap() {
                assert_eq!(item["node"]["can_delete"], true);
            }
        }
        assert_eq!(page["total_size"], leaves.iter().map(|leaf| leaf.1).sum::<u64>());
    }

    #[test]
    fn shared_storage_aliases_and_narrow_roots_match_the_same_rules() {
        for (root, prefix) in [
            ("/storage/emulated/0", ""),
            ("/storage/self/primary", ""),
            ("/data/media/0", ""),
            ("/", "data/media/10/"),
            ("/data", "media/0/"),
        ] {
            let leaves: Vec<_> = MATCHING.iter().map(|&(path, size, age)| (format!("{prefix}{path}"), size, age)).collect();
            let leaves: Vec<_> = leaves.iter().map(|(path, size, age)| (path.as_str(), *size, *age)).collect();
            let page = cleanup(&scan(root, &leaves), 0);
            let counts: Vec<_> = page["groups"].as_array().unwrap().iter().map(|group| group["count"].as_u64().unwrap()).collect();
            assert_eq!(counts, [3, 3, 1, 1, 2], "{root}");
        }
        // A scan of DCIM itself still knows where .thumbnails sits.
        let page = cleanup(&scan("/sdcard/DCIM", &[(".thumbnails/1.jpg", 4, Some(1))]), 0);
        assert_eq!(listed(&page)["thumbnails"], ["/sdcard/DCIM/.thumbnails"]);
        // Paths outside shared storage match nothing.
        let page = cleanup(&scan("/data/local/tmp", &[("DCIM/.thumbnails/1.jpg", 4, Some(1)), ("x/.trashed-1-a", 1, Some(1))]), 0);
        assert!(page["groups"].as_array().unwrap().iter().all(|group| group["count"] == 0));
    }

    #[test]
    fn matched_folders_are_listed_whole_and_bytes_count_once() {
        let store = scan("/sdcard", &[
            ("WhatsApp/Media/WhatsApp Images/Sent/.trashed-1-a.jpg", 6, Some(1)),
            ("WhatsApp/Media/WhatsApp Images/Sent/b.jpg", 4, Some(1)),
            ("DCIM/.thumbnails/.trashed-1-c.jpg", 3, Some(1)),
            ("DCIM/.trashed-1-empty", 0, Some(1)),
        ]);
        let page = cleanup(&store, 0);
        let listed = listed(&page);
        assert_eq!(listed["whatsapp_sent"], ["/sdcard/WhatsApp/Media/WhatsApp Images/Sent"]);
        assert_eq!(listed["thumbnails"], ["/sdcard/DCIM/.thumbnails"]);
        assert!(listed["trashed"].is_empty(), "nested and empty entries are not listed again");
        assert_eq!(page["groups"][0]["size"], 10);
    }

    #[test]
    fn listing_is_bounded_and_largest_first_with_full_totals() {
        let names: Vec<_> = (0..80).map(|index| format!("Pictures/.trashed-1-{index:02}.jpg")).collect();
        let leaves: Vec<_> = names.iter().enumerate().map(|(index, name)| (name.as_str(), index as u64 + 1, Some(1))).collect();
        let page = cleanup(&scan("/sdcard", &leaves), 0);
        let trashed = &page["groups"][3];
        assert_eq!(trashed["count"], 80);
        assert_eq!(trashed["size"], (1..=80).sum::<u64>());
        let sizes: Vec<_> = trashed["items"].as_array().unwrap().iter().map(|item| item["node"]["size"].as_u64().unwrap()).collect();
        assert_eq!(sizes, (31..=80).rev().collect::<Vec<_>>());
    }

    #[test]
    fn deletions_update_matches_and_stale_scopes_are_refused() {
        let store = scan("/sdcard", MATCHING);
        assert!(store.cleanup_json("old", 0).is_err());
        let thumbnails = store.response.nodes.iter().position(|node| node.name.as_ref() == ".thumbnails").unwrap();
        let plan = store.prepare_delete("generation-a", 0, thumbnails as u32).unwrap();
        let mut store = Some(store);
        finish_delete(&mut store, &plan, Ok(r#"{"status":"ok","message":"Deleted"}"#.into())).unwrap();
        let store = store.unwrap();
        assert!(store.cleanup_json("generation-a", 0).is_err());
        let page = cleanup(&store, 1);
        assert_eq!(page["groups"][2]["count"], 0);
        assert_eq!(page["groups"][0]["count"], 3);
    }
}
