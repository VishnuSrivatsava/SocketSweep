# Archive files to the computer

Tracked in [#272](https://github.com/VishnuSrivatsava/SocketSweep/issues/272).

Select files in **Search**, then choose **Archive selected**. One review lists
every file. After you confirm and pick a folder, each file is copied to the
computer, checked, and only then deleted from the phone. Archive works in
normal-mode scans of shared storage, for files you could both save and delete;
at most 1,000 files at once.

## What happens to each file

1. **Copy.** The file is saved exactly as **Save selected** saves it: staged
   beside the folder, size-checked, and published without replacing anything.
   A clashing name gets a number, like `clip (2).mp4`.
2. **Read back.** The published copy is read from disk and must hash
   (SHA-256) to the bytes that arrived from the phone.
3. **Check on the phone.** Once every file is copied, the phone hashes each
   original with the daemon's `HASH full` command (see
   [duplicates.md](duplicates.md#protocol)). It refuses a file whose size or
   modification time differs from the scan.
4. **Delete.** Files whose phone hash equals their copy's hash are deleted one
   at a time, by scan ID, under the same rules as any reviewed delete. The
   selection is checked again just before.

## What stays on the phone

A file stays on the phone when any step fails for it:

- its copy failed, or the archive stopped before reaching it;
- its copy did not read back as received;
- the destination folder could not be synced after saving it;
- it changed on the phone after the scan, or no longer matches its copy;
- the phone could not read it to check;
- the archive was cancelled before it was deleted.

The first failed copy stops copying the rest, but copies made before it are
still checked and deleted. Copies of kept files stay in the folder. The result
says how many files were archived, how many kept, and how many could not be
confirmed; the diagnostic log lists each file with its reason.

## Cancelling and failures

**Cancel** stops the run at the next file and deletes nothing more. If a
delete fails or loses its reply after being sent to the phone, that file is
reported as unconfirmed rather than kept on the phone, the copy stays in the
folder, and the scan is discarded like after any failed delete: reconnect and
rescan before continuing. Everything confirmed archived before it remains
archived.
