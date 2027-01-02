# Frontend refactor validation

Use a Linux sandbox for every checkpoint. Report Linux results separately from browser viewport checks. Run npm test and npm run build in frontend. The build includes the TypeScript check. Run npm run test:integration with REQUIRE_SANDBOX=1 and SANDBOX_API_BASE pointing to a fresh local server. See development.md for the Linux launcher. Run cargo test --workspace --locked from the workspace root.

Use one browser version and a fixed clock. On a fresh database compare the top 900 pixels of the overview at widths 320, 390, 768 and 1440, then Connect and RX at 1440. Mask timestamps and inline code containing temporary server addresses. Check horizontal overflow and browser errors. Navigate from home to Connect, back, forward, home, RX, beatmaps and back. The final URL must restore RX.

For intermediate passes serve each new dist against the same Rust API. Verify the final assets again from a rebuilt release executable with no overrides. Record the exact scope of platform-specific skips. The Linux, Docker and off-site checks in development.md and operations.md are separate from browser parity.
