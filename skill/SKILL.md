---
name: tabkoala-browser
description: Use for work on websites in the person's TabKoala browsers, such as a back office they are signed in to. Not for work that a command line or an API can do.
---

<!-- TabKoala Manager keeps this file up to date while an app is connected. -->

# Working in a TabKoala browser

Each browser belongs to one brand or purpose and keeps its own sign-ins. Its MCP server is named after it. Check that name before you act.

- Use a command line or an API when one can do the job. Open the browser for what only a website offers.
- At a sign-in, a captcha or a one-time code, call `ask_user` with one sentence that says what to do. Do not stop, and never ask for a password or a code.
- If the answer is that nobody has replied yet, call `ask_user` again with the same reason.
- When the task is done, leave the result on the screen and call `finish_task`. The person checks the work from that record.
