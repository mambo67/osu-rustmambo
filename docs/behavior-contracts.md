# Browser behavior contracts

- The home button returns to the overview. Branding uses server_name with RustMambo as fallback. The UI stays English even with an old language preference.
- A beatmap takes precedence over a positive player ID, then a named view. Unknown views return to the overview. Invalid modes become 0. RX applies only to mode 0. Normalize two-letter country codes to uppercase.
- Country changes replace history. Changing difficulty on a map replaces history. Other view transitions push history. Preserve unrelated query parameters and the fragment. Clear search filters when leaving the beatmap browser.
- A visible tab polls every 30 seconds. A dashboard request has a 10-second deadline including the response body. Preserve partial successes and ignore superseded results. A newer staff stats refresh wins over an older dashboard response.
- Preserve the signed-in user on a temporary network failure. Existing session expiry and forbidden responses clear local state as before. Never send a profile token as a query parameter.
- Preserve the API distinction between JSON results, thrown profile errors, boolean announcement status, raw media upload bodies and live EventSource messages.
