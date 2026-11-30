# Provider and action compatibility fixtures

`providers_legacy.json` contains 42 synthetic replies that fix the launcher provider
wire contract. Comparisons cover row order, kind, title, subtitle, icon, score,
legacy Action payload and intent. The launcher fixture uses temporary snippet,
quicklink, clipboard and usage stores, fixed applications and currency rates, a
fixed UTC instant, and an empty process snapshot. Currency/stock services remain
disabled, so capture does not issue network requests. Process IDs and user content
are not recorded. An additional explicit snippet contract asserts every row field.

Time-zone queries use the explicit fixed UTC instant. `today` and `calendar` use
local noon on 2026-01-15, fixing their local date independently of the machine's
TZ. Tests exercise the fixture in UTC and Africa/Cairo. No test changes the process
TZ or another process-global environment variable.

`actions_legacy.json` lists all 35 existing wire action shapes. The tests assert
exact round trips and explicit routing for CLI, serve, and GTK. Optional legacy
fields have separate backward-compatibility assertions. Fake platform ports check
literal arguments, scheduling, unavailable helpers, target revalidation, immutable
process identity and command fingerprints. Temporary storage tests cover clipboard
pin/delete/restore, snippets, notes, events, capture settings and usage timing.
Confirmation tests bind action and query generation and check one-use completion.
No tests launch applications, change the real clipboard, or terminate processes.

The provider registry preserves this order: city mode; resource mode; stock work;
quick/rate prelude; emoji; symbols; containers; process reads; file buffer;
backup restore/export; reminders; event creation/listing; timers;
clipboard configuration; snippet and quicklink editors; quicklinks; notes; quick
results; city conversion/lookup; aliases; apps; clipboard; snippets. Exclusive
claims stop later providers. The registry stores each lane's merge rule and
contribution budget; clipboard status and city conversion rows keep their original
append semantics. Deferred note pages carry provider and full query identity;
changed generation, text, mode, settings revision or file filters rejects a stale
completion. Existing service throttles, debounce, caches and worker ownership live
in `launcher/services.rs` and are requested by the coordinator.
