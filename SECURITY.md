# Security

CR30 Slicer runs on your own computer. It reads model, project and profile files you pick, and talks only to the
Sonic Pad (Moonraker) address you type in, over your own network.

- A project file (.3mf) doesn't bring its own start or end G-code or printer address: yours are kept.
- A profile you import does bring its start and end G-code: you are told when they change. Read them first, since
  the printer runs them as they stand.
- Moonraker is normally reached over plain HTTP. Keep the Sonic Pad on a network you trust, and don't open its port
  to the internet.

## Reporting a vulnerability

Please don't open a public issue. Use the repository's **Security** tab, **Report a vulnerability** (GitHub's private
reporting), with what you found and how to reproduce it.
