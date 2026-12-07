# Engineering Core (project)

- Build and test configuration lives in `.pi/engineering.json`; the shared SDK environment is a registered profile (`eng env list`). Do not duplicate paths or runner details here.
- Use the configured tasks; do not attach to Tmux, create containers, or bypass SDK initialization.
- Keep manual builds mutually exclusive with runner builds in the same environment.
- Preserve public interfaces unless approved; follow the project's language standard and coding conventions.
- Test retry, timeout, cancellation, reconnection and callback lifetime where relevant; use fakes and manual executors for deterministic unit tests.

<!-- Add architecture, ownership, coding standards and test expectations for this module outside the managed block. -->
