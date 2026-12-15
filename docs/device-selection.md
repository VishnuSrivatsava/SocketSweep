# Selecting an Android device

Tracked in [#4](https://github.com/VishnuSrivatsava/SocketSweep/issues/4).

Setup lists the serial, available model, and state of devices reported by
`adb devices -l`. Exactly one ready device is selected initially. With multiple
ready devices, choose one explicitly before connecting. Offline, unauthorized,
USB-permission-denied, and other unavailable states cannot be connected.

Refresh updates the list. The chosen serial remains selected even when it
disappears, becomes unavailable, or the list order changes. A disconnected
selection stays visible and blocks Connect; choosing another phone is an
explicit action. Selection survives refreshes, connection errors, and stopping
within the running app. It is not saved across app restarts.
If discovery fails, the selected device's status is unavailable rather than
claimed disconnected; Connect stays blocked until discovery succeeds. Setup shows
a short error with recovery guidance. Raw command diagnostics are escaped,
limited to 4,096 UTF-16 code units using the shared diagnostic-text bound, and
collapsed under **Technical details**. Expanded details scroll within a bounded
panel instead of filling the setup screen.

Discovery runs on entering Setup or results, on Refresh, and when ADB reports that its
device list changed (plug-in, unplug, authorization). Open scan results
also recheck periodically in case the watcher misses an event. One `adb track-devices` client runs while the app is open. Its
messages carry no device data: a change that differs from the previous list
re-runs the normal `devices -l` discovery, so readiness always comes from a
fresh list. The watcher's opening snapshot is a baseline, not a change, and
bursts within 250 ms become one discovery. A change during a pending discovery
runs one more discovery after it, so an older in-flight result is never final.
If the watcher ends, for example because another tool restarted the ADB
server, it is not restarted in a loop that could keep killing another adb
version's server. The next successful discovery, such as Refresh, re-arms it.
Repeated requests from that setup hook share one pending `list_devices` call,
including development StrictMode's effect replay. Once it settles, Refresh
starts a new command; completed device lists are never reused as a cache.
Its result is a snapshot. Connect checks the selected serial against a fresh
list in Rust before pushing or launching the daemon. If it vanished after the
displayed snapshot, startup fails; there is no first-device fallback. If it
vanishes after that check, subsequent `-s` commands still target only that serial
and fail normally. A model label is display text, never a connection identifier.
Results show the model and serial that was selected for their session.

If a phone disappears during connection, Setup clears the connection warning
when discovery sees that phone become ready again. Diagnostics keep the error.
If a successful device list shows a phone missing or unavailable after a scan,
its tab shows **Connection lost** and keeps the last results visible. Choose
**Close results**, reconnect the phone and start a new session from Setup.
Plugging the cable back in cannot restore the old scanner session.

## Several phones

Each connected phone has its own tab beside **Setup**. A tab is titled with
the phone's model; phones of the same model add the last four characters of
their serial, or the whole serial if those match too. A phone without a model
is shown as "Android device". A spinner marks a tab that is scanning or busy.

Connecting opens the phone's tab and starts its scan. If you have moved to
another tab while it connected, the new tab opens in the background. In the
picker, a phone that already has a tab reads **Connected** and cannot be
chosen; if it is still selected, Connect stays disabled until you choose
another phone. Discovery runs whenever the Setup tab is shown.

Tabs that are not on screen stay loaded. Their view, zoom, page and scroll
position are kept, and they do not query the phone again when shown. A hidden
tab cannot be clicked, focused or read by assistive technology. While a
delete confirmation or a file transfer is open, the other tabs are disabled;
leaving a tab withdraws a confirmation that was still loading.

Each tab's requests name its own serial and scan, so one phone's actions never
reach another. A failed scan or delete stops only that phone's session and
closes its tab. If that tab was on screen, Setup opens and shows the failure
with the phone's name; otherwise you stay where you are and the Setup tab
shows a red dot until you open it. Toasts start with the phone's tab title and
log lines with its serial. Use the arrow keys, Home and End to move between
tabs.

## Ownership and bounds

[ADB's documented CLI](https://android.googlesource.com/platform/packages/modules/adb/+/refs/heads/main/docs/user/adb.1.md)
provides long device listing and explicit `-s SERIAL` targeting. No native ADB
library is added. Listing uses the existing 15-second command deadline and
256 KiB limits for each captured output stream. Invalid lists and duplicate
serials fail rather than guessing a transport. Resolve duplicate serials by
disconnecting duplicate transports; transport-ID selection is not implemented.

Version checks and device discovery are host-wide read-only commands. Session
startup, privilege checks, file operations, and forwarding cleanup retain the
selected serial through [owned daemon sessions](daemon-sessions.md). Each
session is kept per serial: connecting a phone leaves other phones' sessions
alone, and a phone whose session still answers must be disconnected before it
can connect again. A new scan gets a new generation; old IDs and
destructive confirmations cannot be reused for a different session. Root mode
still requires verified read-only root access and never restarts adbd.

Refresh and selection are disabled during connection. Connect is disabled while
discovery is pending/failed or the selected device is unavailable. A synchronous
action guard prevents repeated clicks from starting duplicate connections.
Discovery responses from a superseded request or a completed setup phase cannot
replace current state. Native select/label controls retain keyboard access;
unavailable states have visible explanations and status text.

## Validation

Rust parsing tests cover USB, wireless, emulator, model metadata, CRLF, empty and
invalid output, unavailable states, and duplicate serials. A fake ADB fixture
checks discovery afresh, starts the second selected serial with the real
host-built daemon, and rejects unavailable/missing/invalid selections while
another ready device remains listed. The fixture rejects any device command
that does not target its configured serial. Existing same/different-serial
session isolation, generation invalidation, authentication, deletion, and root
tests remain enabled.

Node tests cover initial selection, preservation, and status guidance. The
built-UI mocked-IPC replay covers an oversized ADB-server startup dump, bounded
collapsed details, markup escaping, retry recovery, multiple ready devices,
disabled unavailable options, model-text escaping, refresh locks/failure, unplugging, reordering,
reconnection, a stale displayed device at startup, duplicate clicks, result
identity, explicit switching, and confirmation invalidation. These fixtures do
not prove real USB transport, physical hotplug timing, or root-manager behavior.
A separate development-React fixture requires StrictMode's two effect setups,
asserts that they launch one discovery command, and checks repeated refreshes,
success/error retries and late responses after unmount. These requests are
mocked; the fixture neither starts nor stops a real ADB server. Coalescing this
app's discovery does not resolve an external process occupying ADB's port.

No native app, real ADB, or phone test was run locally. For a manual check, build
the app yourself using the README steps, then:

1. Connect two authorized phones/emulators. Confirm that neither is chosen
   initially and select the second one. Scan and verify the displayed serial.
2. Stop, unplug that device, and refresh. It must remain selected as disconnected;
   the other phone must not be used automatically.
3. Reconnect/authorize it, refresh, and scan again. Also try unplugging between
   Refresh and Connect; startup must fail instead of switching phones.
4. Stop, explicitly select the other phone, and scan. Old results and deletion
   confirmations must be gone. Root mode, if available, remains read-only.
5. Repeat with two app instances; stopping one must leave the other's session
   functional. Keep real device results separate from host/mock validation.
