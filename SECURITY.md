# Security policy

PDMS holds a county's policies, contracts and other official records, and its
audit log is meant to stand up as evidence. We take reports about its security
seriously and thank everyone who reports a problem responsibly.

## Reporting a vulnerability

**Please don't report security problems in public issues, pull requests,
discussions or commit messages.** This repository is public, and details
posted there reach everyone running PDMS before a fix exists.

Report privately instead:

1. **Preferred:** use GitHub's private reporting. On the repository's
   **Security** tab, choose **Report a vulnerability**. Only the maintainers
   see the report.
2. **If that button isn't there:** open an ordinary issue titled "Security
   contact request" that says **only** that you have something to report.
   Don't include any detail. A maintainer will reply with a private way to
   send it.

A useful report includes:

- the PDMS version or commit (`pdms --version`, or the footer's **Source
  code** link);
- what an attacker could do, and what access they need first (none, any
  signed-in person, a particular role, an administrator, shell access to the
  server);
- the steps to reproduce it, on a test installation with demo data
  (`seed-demo`), never with real county records or real people's data;
- any configuration that matters (SharePoint or local storage, Microsoft
  sign-in, the bundled Caddy or your own proxy).

## What happens next

- We aim to acknowledge a report within **5 business days** and to tell you
  whether we can reproduce it within **15 business days**.
- We fix confirmed problems in order of severity. High and critical problems
  come before other work.
- We ask you to keep the details private until a fix is released, or for
  **90 days** from your report, whichever is sooner. If a fix needs longer,
  we'll explain why and agree a date with you.
- When the fix is released, the changelog says that a security problem was
  fixed and which version to upgrade to. The details are published only once
  installations have had time to upgrade. With your permission, we credit
  you.

PDMS is maintained by a small county IT team, so these are aims, not
guarantees. We'll keep you informed if we're slower.

## Supported versions

PDMS has not reached 1.0. Until then, **only the latest commit on `main`**
gets security fixes. After 1.0, the latest release gets them, and the
changelog will say if an older release does too.

## Scope

**In scope:** the code in this repository. That covers the web application,
the worker, the command line, the REST API, the database migrations, the
Docker image and Compose files, `install.sh`, and the backup and restore
scripts.

**Out of scope** (please report these to their owners instead):

- problems in a dependency that don't affect how PDMS uses it. Report those
  upstream. If one does affect PDMS, tell us too;
- the setup of a particular installation: its Microsoft Entra tenant, its
  SharePoint site, its mail server, its network or its host;
- reports that need someone to already be an administrator of PDMS, or to
  have shell or database access to its server, unless they let that person
  get past something PDMS promises to protect even from administrators (for
  example, a Restricted document's visibility or the audit chain);
- missing security headers or cookie flags without a way to exploit them,
  rate limits on public pages, and the output of automated scanners without
  a working example;
- social engineering and physical attacks.

Please don't test against a county's live installation. Install a copy with
demo data instead (README, "Install", and CONTRIBUTING.md, "Develop").

## How PDMS protects itself

This is a short summary for reporters and administrators. The details are in
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and
[docs/ADMIN_GUIDE.md](docs/ADMIN_GUIDE.md).

- **Sign-in:** Microsoft Entra ID single sign-on, plus a break-glass local
  administrator with an Argon2id password, an authenticator code (TOTP) and
  a lockout after repeated failures. Sessions expire after a period of
  inactivity and at a fixed maximum age, and are ended when an account is
  deactivated or its credentials change.
- **Access:** one authorization engine decides every permission, and
  database queries apply the same rules, so lists, search, calendars, feeds,
  exports and the API show only what the person may see. Documents are
  Department, County-wide or Restricted. Restricted documents need an
  explicit grant, even for administrators.
- **Audit:** every change is recorded in a hash-chained audit log, in the
  same database transaction as the change. `pdms verify-audit` checks the
  chain, and entries can be forwarded to a log platform.
- **Files:** uploads are limited in size, their type is detected from their
  content, and they can be scanned by ClamAV. Only a short list of types can
  be opened in the browser (D-118); everything else downloads. Each file's
  SHA-256 is recorded and checked by `pdms verify-integrity`.
- **Web pages:** a strict Content Security Policy (no inline scripts or
  styles, nothing loaded from other sites), HSTS behind HTTPS, and session
  cookies marked `HttpOnly`, `Secure` and `SameSite`.
- **Secrets:** settings secrets and the Microsoft 365 certificate key are
  stored encrypted with the installation's master key, which lives in
  `secrets/`, outside the database. Back up `secrets/` with the database
  (docs/BACKUP.md), and protect both copies.
- **Deployment:** the image runs as a non-root user with a read-only file
  system. Compose passes secrets as files. The database isn't reachable
  from outside Docker unless the installer is asked to publish it, and then
  only on the host's loopback address.
- **Dependencies:** CI fails when a Rust dependency has a published security
  advisory (`cargo audit`). An advisory we've accepted is listed, with the
  reason, in `.cargo/audit.toml`.

## For contributors

- Never commit secrets, internal host names or addresses, or real people's
  data. `.gitignore` keeps the usual ones out, but check `git status` before
  you commit.
- Don't describe vulnerabilities in code comments, commit messages, issues or
  pull requests. Write neutral, product-focused messages, for example
  "Uploads: check the file type before scanning". The fix itself is reviewed
  privately.
- The rules every change follows (Content Security Policy, permissions,
  audit in the same transaction, no panics in app code) are in
  [CLAUDE.md](CLAUDE.md), "Rules that always apply".
