# Frontend boundaries

App composes the active view, staff panel and sidebar. UI state shared between views must survive navigation. Route parsing and URL construction stay separate from browser history writes. Keep the selected profile mode independent from the overview mode.

The dashboard owns cancellation, request generations and status messages. ProfileRequests owns the profile cache. Identity changes invalidate that cache. Authentication owns the token and form state. Staff actions depend on the session and trigger a refresh of the current view.

Keep src/api.ts as the import path for existing consumers. Leaf modules must import their dependencies directly to avoid cycles. Node tests use explicit .ts extensions for runtime imports. Preserve the order of styles in src/styles.css. Rebuild dist after modifying the frontend.
