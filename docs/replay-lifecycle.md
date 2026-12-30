# Replay lifecycle for regression checks

Score submission stages replay bytes, records score state and attempts publication. Pending journals support restart recovery. A staged file, a committed score and a published replay represent distinct states. Keep the existing ordering and cleanup rules.

The browser consumes availability flags and uses authorized replay routes. Preserve unavailable, missing and restricted responses and the separation of Vanilla and RX. Run the workspace replay tests and scripts/test-replay-availability.py against an isolated release build. The Linux restart and rollback drills in operations.md remain separate deployment checks.
