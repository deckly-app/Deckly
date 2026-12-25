# Marketplace: failure and scale results

What happens with a catalog of 1,000 plugins, more than 100 updates at once,
and things that go wrong in the middle. Measured on 2026-12-25 at commit
`8bb0e21`.

Everything here ran on one computer, with made-up plugins (small shell
scripts), a test signing key, and a file server on the same computer.
**These are not live network numbers**, and real plugins start more slowly.

- Computer: AMD Ryzen 7 7700X (8 cores), 32 GB, Linux 7.4 (CachyOS), rustc 1.99.1.
- Speed: release build. "Memory" below means folders on tmpfs, "disk" means
  btrfs on a SATA SSD (Kingston SKC400).
- Windows and macOS: nothing was measured. The tests of the CI run there; see
  [Unknown](#unknown).

## Speed

### Large catalogs

Three rounds. Each cell shows the median of the slowest round and the worst
value of all three, in milliseconds. Runs are per round.

| | Runs | 1,000 plugins | 5,000 | 10,000 (the limit) |
| --- | --- | --- | --- | --- |
| Size of the catalog | | 1.3 MB | 6.3 MB | 12.6 MB |
| First load: check signatures, save, index; median / worst | 10 | 8 / 14 | 42 / 67 | 83 / 118 |
| Check again, nothing new | 10 | 15 / 18 | 76 / 86 | 170 / 173 |
| Open from the saved copy, no network, until cards show | 10 | 13 / 14 | 42 / 53 | 81 / 94 |
| One search | 400 | 0.01 / 0.05 | 0.09 / 0.41 | 0.17 / 0.71 |
| One frame, nothing moves | 300 | 0.14 / 0.41 | 0.46 / 0.83 | 0.86 / 1.61 |
| One frame while scrolling | 600 | 0.16 / 0.43 | 0.49 / 0.79 | 0.90 / 1.23 |
| One frame with a new search in it | 150 | 0.19 / 0.43 | 0.57 / 1.17 | 1.07 / 1.94 |

A frame is the work of the processor for the Marketplace window: layout and
triangles, without the graphics card. 60 frames a second leave 16.7 ms.

### 120 updates with 1,000 plugins listed

Three queues each, all 120 updated, never more than three downloads at once,
each plugin started once.

| | Memory | Disk |
| --- | --- | --- |
| The whole queue, median / worst | 2.9 s / 2.9 s | 11.8 s / 11.9 s |
| Comparing 120 before the question | 26 to 28 ms | 26 to 28 ms |
| One frame during the queue while scrolling, median / worst | 1.5 / 2.7 ms | 1.4 / 7.1 ms |
| One frame of Installed with 120 plugins, median / worst | 1.1 to 1.3 / 1.5 ms | 1.1 to 1.2 / 1.8 ms |

### The program itself

A release build with the test catalog, 125 plugins installed, in a separate
X server without a graphics card, so its memory includes a software renderer.
These are single looks, not series:

- 124 updates after one question took about 3 seconds (folders in memory).
  123 were updated, one that does not start was put back, and one that asks
  for more was left for a review.
- Memory (PSS): 223 MB with the main window, 269 MB with the Marketplace
  open, 312 MB after the queue. In an earlier start, before the two fixes
  below: 298 MB with the Marketplace open and 313 MB after scrolling through
  all cards.
- Processor time while nothing happens, Marketplace open: 0.00 to 0.15 s in
  15 s. On Wayland, main window only: 0 in 30 s once it had started.

## What goes wrong, and what is left

"Run" means that it really happened to a process or a file; "simulated" means
that the test made the input or the clock look that way.

| Scenario | Test | How | Seen |
| --- | --- | --- | --- |
| Deckly is killed during "Update all" | `killed_during_update_all_every_plugin_is_one_whole_version_at_the_next_start` | Run: SIGKILL while downloading, unpacking, swapping, at the first start, after an update; 7 kills | At each next start every plugin is one version, byte for byte, with its settings. Keys are unchanged. What was reported as updated stays updated. Going back works afterwards |
| The same at 60 times spread over the queue | `killed_at_many_moments` (ignored) | Run | 16 kills while unpacking, 9 after the swap, 20 in between; 15 times the queue was faster. No damage |
| The same right before or after each file is renamed | `killed_before_and_after_each_rename` (ignored, needs gdb) | Run, 170 kills | 5 of them hit the moment in which no version is in place. No damage |
| Deckly is killed during an import with missing plugins | `killed_during_an_import_the_profile_is_whole_or_absent_and_can_be_finished` | Run, 5 kills | The profile is there with all pictures or not at all; importing again and installing what is missing finishes it |
| A queue with new access, a removed action that a key uses, another publisher, changed files of the same and of another size, a download that breaks off, releases revoked meanwhile, plugins that do not start, and a catalog that expires | `a_queue_in_which_everything_goes_wrong_changes_only_what_was_agreed_to` | Run through the window and the plugin host; clock and server simulated | 4 updated, 12 failed, 4 to review. Nothing that asks for more or drops a used action was installed, also not with "Try failed again" when a newer release asks for more. A key of another plugin worked at every step |
| No network after a restart | the same test, and `a_notice_stops_a_copy_although_updates_are_not_looked_for` | Server simulated as gone | The revoked plugin stays blocked, all others run |
| 1,000 cards | `a_thousand_plugins_can_be_scrolled_through` | Run without a screen | Every plugin can be reached; never more than 160 icons in memory |

These were covered before and were not repeated: a stop between any two steps
of a replacement (`rollback.rs`, `replacement.rs`), a review before each single
update and an action put on a key meanwhile (`updating.rs`, `update_all.rs`),
going back (`updating.rs`), and imports whose plugins cannot be had
(`missing.rs`).

## Found and fixed

Both were seen in the running program, only for a moment per update, and did
not change what was installed:

- The list of installed plugins showed a plugin that was being updated by its
  ID, moved it to the top, and could say that Deckly cannot tell where it came
  from. It now keeps its row until the new version has started.
- "Missing (1)" could appear in the side bar during an update. A plugin whose
  new version is starting is not called missing any more.

Test for both: `a_plugin_keeps_its_row_while_its_new_version_starts`.

Letters could stay invisible in the Marketplace ("iscover" for "Discover"),
seen in 1 of 15 starts on X11 with the main window covered. eframe 0.36.2
(and 0.38.1, read only) keeps new letters of a covered or hidden window to
itself until that window is drawn again. Deckly drew its notice after the
Marketplace, so letters that the notice used first were missing there. It now
draws the other windows last. The cause was found in the code and is held by
the test `other_windows_get_all_new_letters`; the program itself was not
watched again for it.

## Limits

Reached here: 10,000 plugins listed; 125 plugins installed; 124 updates in one
queue. Set in the code and only read there: 16 MiB for a catalog, 1,000
releases of a plugin, 10,000 revocations, 100 MB for a package, 10 seconds for
a plugin to answer after its start. "Update all" has no limit of its own.

The time of a queue grows with the number of plugins, because they are put in
place one after another; one that never answers holds up the line for those 10
seconds.

## Unknown

- **Windows and macOS, beyond the CI.** Since 2026-12-25 the tests with
  plugins run on the CI's Windows and macOS as well: installing, updating a
  running plugin, an update that fails, going back, revoking, removing, the
  queue, and Deckly killed in the middle (7 kills of an update, 5 of an
  import). On Windows a small program of the tests stands in for the shell
  scripts. They found one thing that only Windows does and one that every
  system does, both fixed; see `rollback/left_running.rs`:
  - A program that a plugin had left running kept the plugin's folder in
    use, so the plugin could be neither updated nor removed, and after a
    failed update no version could be put back.
  - A plugin that stopped was shown as running for as long as a program that
    it had started ran.

  Not known: the program itself on a real Windows or macOS computer, a virus
  scanner that holds files for more than two seconds, plugins that leave a
  web view behind, and the speed. A Windows plugin that hangs while Deckly is
  killed keeps its folder until it ends; Deckly then says so and puts
  nothing in its place. The ignored tests (60 and 170 kills, a full disk)
  were run on Linux only.
- **Wayland.** The program was started and looked at, but not operated: the
  separate compositor had no mouse. The tests do not depend on either.
- **A power cut.** Killing a process does not lose what the system has yet to
  write to the disk.
- **Real networks, real plugins, a real graphics card**, and a queue on a hard
  disk.

## Repeat it

```sh
# Speed. TMPDIR chooses the disk.
cargo test --release -p deckly measure_ -- --ignored --nocapture --test-threads 1
# Kills; DECKLY_KILLS says how many.
cargo test -p deckly killed_at_many -- --ignored --nocapture
cargo test -p deckly killed_before_and -- --ignored --nocapture
```

For the program itself see `prepares_a_folder` in
`crates/deckly/src/marketplace/tests/scale.rs`.
