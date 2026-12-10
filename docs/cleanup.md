# Safe to clear

The **Safe to clear** view lists common space users that are usually safe to
delete, each with its size and a one-line reason. It uses only the paths, sizes
and modification times already in the scan. Nothing runs on the phone, and
nothing is deleted from this view directly: selected items go through the same
reviewed delete as everywhere else.

## Rules

Paths are relative to shared storage: `/sdcard`, `/storage/emulated/<user>`,
`/storage/self/primary` or `/data/media/<user>`. Matching uses exact path
components, so a folder with the same name somewhere else is not listed.

| Rule | Matches | Why it is usually safe |
| --- | --- | --- |
| WhatsApp sent media | Folder `WhatsApp/Media/WhatsApp <kind>/Sent`, at the top level or under `Android/media/com.whatsapp/`; `WhatsApp Business/Media/WhatsApp Business <kind>/Sent`, at the top level or under `Android/media/com.whatsapp.w4b/` | Copies WhatsApp keeps of media you sent. The originals usually stay in your gallery or folders. |
| Telegram downloads | Folder `Telegram/Telegram Images`, `Telegram Video`, `Telegram Audio` or `Telegram Documents`, at the top level, under `Android/media/org.telegram.messenger/` or under `Android/data/org.telegram.messenger/files/` | Media Telegram saved from your chats. It can be downloaded again while the chat still has it. |
| Gallery thumbnails | Folder `DCIM/.thumbnails` | Small previews. Android rebuilds them when it needs them. |
| Android trash | Any file whose name starts with `.trashed-` (and has more after it) | Files you deleted. Android keeps them for 30 days, then removes them for good. |
| Old app installers | Any file ending in `.apk` (any letter case) inside `Download/`, last modified more than 30 days before the scan | An installed app does not need its installer. Files with no known time are not listed. |

## How matches are counted

- Only live, counted entries with a nonzero size are listed. Empty folders are
  left out.
- A matching folder is listed whole and is not searched inside, so no listed
  item sits inside another and each byte counts once. For example, a
  `.trashed-` file inside a WhatsApp `Sent` folder counts under WhatsApp.
- Each rule reports its full count and size. It lists up to 50 items, largest
  first.
- Every rule appears in the reply in the order above. The view shows only
  rules with matches.
- Root scans are read-only: matches are shown, but nothing can be deleted.

## Freshness

Results come from the current scan and revision. After a delete, the view
reloads from the updated scan. Changes made on the phone since the scan show
up after a rescan. The reviewed delete still checks each item before removing
it.

## Tests

`scan_store/cleanup.rs` tests every rule against exact matches and look-alike
paths, shared-storage aliases and narrow roots, nesting, the 50-item bound and
deletion revisions. `tests/cleanup_summary.test.mjs` checks how the frontend
validates replies. The browser fixture covers the review, the delete request
(node IDs only) and the folder links.
