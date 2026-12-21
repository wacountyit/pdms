# First administrator without an email address: design

- **Date:** 2026-12-21
- **Status:** approved on 2026-12-21, with the answers in §9 (worked into
  the sections above it).
- **Item:** "First administrator account" in ROADMAP §0.3 (§0.5 item 4).
  Commit messages start with `FA:`.
- **Decided already (2026-10-28):** email becomes optional for the
  break-glass administrator the installer creates.
- **Why:** the break-glass administrator is for emergencies, such as an Entra
  outage or a sign-in misconfiguration. It signs in with a username, a
  password and an authenticator code. Today it must still have an email
  address, because `users.email` is required and unique. This causes three
  problems:
  - An installer has to invent an address (the default is
    `admin@<domain>`). Nobody reads it, so mail sent to it is lost.
  - If the made-up address is a real person's, that person's Microsoft
    sign-in is refused with "email in use". Their Entra account is also
    reported as a conflict at every sync, because email must be unique
    (`admin/users.html` help text, `oidc.rs` `email_in_use`, `entra_sync.rs`
    `email_conflict`).
  - The address is a second sign-in name for a password-and-code account,
    which adds nothing.

## 1. What changes for an administrator

1. **Installer.** `install.sh` asks "Administrator email (optional, Enter for
   none)" with no default.
   - The username question comes first and is required, as today
     (default `sysadmin`).
   - The account is created when a username is given; email no longer
     decides that.
   - `PDMS_INSTALL_ADMIN_EMAIL` still presets an address. Leaving it unset
     means no email, also in unattended runs.
2. **CLI.** `pdms create-admin --name <name> --username <name>
   [--email <email>]`.
   - At least one of `--username` and `--email` is required. With no email,
     `--username` is required.
   - Running it again resets the account it finds, as today:
     - by username when `--username` is given;
     - otherwise by email.
     - If the username and the email belong to two different accounts, it
       stops and changes nothing.
   - The authenticator app shows the email as the account label, or the
     username when there is no email.
   - The output no longer says "(or the email address)" for an account
     without one.
   - The installer and `create-admin` don't depend on the setting in item 3.
     They make the break-glass account, which the 2026-10-28 decision allows
     to have no email.
   - **New command `pdms create-local-user`**, for special-use accounts. It
     takes the same arguments and works the same way as `create-admin`, but
     doesn't give the account the administrator role.
     - It may leave out `--email` only while the setting in item 3 is on.
       Otherwise it stops with "Accounts without an email address are off
       (Administration → Sign-in)".
     - Running it on an existing account resets that account's password and
       authenticator code, as `create-admin` does, and leaves its roles alone.
     - Password and authenticator setup stays on the server's command line.
       No admin page sets another person's password (§9 item 5).
3. **Administration → Sign-in, new setting "Allow accounts without an email
   address"** (`auth.local.allow_no_email`, on/off, **off by default**).
   - **Off:** every account other than the break-glass administrator needs
     an email address, as today. This is the normal case.
   - **On:** administrators may make accounts without one for special use:
     - with `pdms create-local-user` (item 2);
     - or by clearing the email of an account that has local sign-in, on its
       page (item 4).
   - It follows the S1 pattern: stored in the database, and a value in
     `config/pdms.toml` wins and shows read-only (D-111).
   - Turning it off later doesn't change existing accounts that have no
     email. It only stops new ones being made.
4. **Administration → Users.** Only administrators reach these pages
   (directory permission), as today.
   - **New user:** unchanged. Email is required. Those accounts are for
     people who sign in with Microsoft, and the admin page can't give an
     account local sign-in.
   - **The user's page:**
     - An account without an email shows "No email address" in the page
       lede and leaves the Email field empty.
     - With the setting on, an administrator may clear the email of an
       account that has local sign-in and a username. The help text under
       the field says so.
     - Otherwise the Email field stays required, so an address can't be
       removed by accident.
     - The username help no longer says "Leave blank to sign in with the
       email address only" for an account without an email. It says the
       username is required, because it is the only way to sign in.
5. **Warning when admin mail reaches nobody.** When every active
   administrator (the `admin` role with no department, as the installer
   counts them) has no email address, Administration shows:
   > "No active administrator has an email address, so administrator
   > notices (such as a broken audit log or a failed SharePoint or Entra
   > sync) are shown only in PDMS. Add an email address to an administrator
   > account."
   - It appears on **Users** (Administration's first page) and on **Email**.
   - It is a page notice (`flash-info`), shown while the condition holds,
     and is not sent anywhere.
6. **Signing in.** An account without an email signs in with its username.
   Nothing else changes on the sign-in page.
7. **Mail.** An account without an email gets in-app notifications only.
   Its email deliveries are recorded as **skipped**, with the reason
   "no email address", in the same way as "email is not configured" today.
   They show in the deliveries log and are never retried.
8. **Existing installs.** Nothing changes until an administrator turns the
   setting on, or creates an account without an email with `create-admin`.
   Upgrading needs no step.

## 2. Data

Migration `0017_users_email_optional.sql`:

```sql
ALTER TABLE users ALTER COLUMN email DROP NOT NULL;
ALTER TABLE users ADD CONSTRAINT users_sign_in_name
    CHECK (email IS NOT NULL OR username IS NOT NULL);
```

- The existing `CHECK` on the address format and the unique index on
  `lower(email)` already allow NULL. Several accounts can have no email.
- **`users_sign_in_name`:** every account keeps at least one name to sign in
  with and to be found by. The application checks this first and gives a
  clear message (§3). The constraint is the backstop.
- Every existing row has an email, so the migration only relaxes the
  column, and a database restored from before it still loads.
- NULL means "no address". An empty string is never stored: blank input
  becomes NULL.
- The new setting needs no migration. It is a row in the S1 settings table,
  and its absence means off.

## 3. Rules

1. **Who can be without an email:** only an account that has a username,
   which in turn needs local sign-in (an existing rule).
   - **`create-local-user` and the admin page:** only while the setting is
     on (§1.3).
   - **`create-admin` and the installer:** always.
   - **Microsoft sign-in (auto-provisioning) and the Entra sync:** never.
     They still require an address; they refuse or skip accounts without
     one today, and that is unchanged.
2. **Not losing the last sign-in name.** For an account with no email:
   - Clearing the username is refused: "This account has no email address,
     so it needs a username to sign in. Add an email address first."
   - **Remove local sign-in** keeps today's behaviour of clearing the
     username, so it is refused with the same message.
3. **Linking to Microsoft is unchanged.** Accounts are matched only by Entra
   object ID (D-086), never by email. An account without an email can never
   block a person's Microsoft sign-in or show as an Entra sync conflict,
   which is part of the point.
4. **Mentions.** Comment mentions match on email (`comments.rs`), so an
   account without an email can't be mentioned. This is acceptable for a
   special-use account, and the help text says so.
5. **The admin-mail warning** (§1.5) counts active users who hold the global
   `admin` role. It is read-only and has no effect on access.

## 4. Code changes

Making the column nullable turns `email` into `Option<String>` in every
`sqlx::query!` that selects it. The compiler lists them all, and each is
fixed in one of two ways:

- **Can be NULL** (any account may be email-less): the field becomes
  `Option<String>`, and display uses a shared helper.
  - Covers the directory (`UserSummary`, `GroupMember`), sessions
    (`SessionUser`), the admin user pages, the deliveries log, the reports,
    and `create-admin` and `set-username`.
  - The helper is `person_label(name, email, username)` (`user_label`
    already names a function in `directory/admin.rs`). It gives
    "Name (email)", or "Name (username)" when there is no email. It replaces
    the `"{name} ({email})"` formatting in the pickers (documents, workflow,
    integrations, groups, grants).
- **Can't be NULL** (the rows come only from the Entra sync, which always
  stores an address): keep `String`, with a `query!` non-null override
  (`AS "email!"`) plus a `WHERE u.email IS NOT NULL` guard, so a NULL can't
  slip through as an empty value.
  - Covers the Entra sync's linked and person lists, and the SharePoint
    folder-access invitations.
  - A local administrator who was later linked to Microsoft would be left
    out of these lists rather than break them. The sync stores the Entra
    address on its next run anyway.

Further changes, by area:

- **`directory::create_user`** takes `email: Option<&str>`. The admin page
  and the Entra and OIDC paths pass `Some`; only `create-admin` and
  `create-local-user` pass `None`. **`update_user`** takes `Option<&str>`
  and applies §3.
- **`create-admin` and `create-local-user`** share one function, with a flag
  for the administrator role. `create-local-user` checks the setting before
  it changes anything.
  - The 57 calls in tests change mechanically (`Some("…")`). The two test
    helpers keep their signatures.
  - The callers check the setting (the admin route and `create-local-user`),
    not `directory`: `directory` stays the one place for the data rules (§3),
    and `create-admin` uses it without the setting.
- **`clean_email`** gains an optional variant: blank input means `None`, and
  a non-blank value is still checked.
- **Settings:** `auth.local.allow_no_email` (`Kind::Bool`, `Area::SignIn`) in
  `settings::SETTINGS`, with a field in `config.rs` (`[auth.local]`, default
  `false`) and in `config/pdms.example.toml`. It is shown on the Sign-in
  page in a "Local accounts" section.
- **Warning:** one query, `directory::admins_without_email_only(db) -> bool`,
  used by the Users and Email handlers.
- **Mail:**
  - `notifications::dispatch::deliver` records an email delivery to an
    account without an address as `skipped` / "no email address", without
    queuing a job.
  - `delivery::send_inner` re-checks this, for a delivery queued before the
    address was cleared, and skips it the same way, instead of failing
    and retrying 6 times.
- **Test email box** (Administration → Email): pre-filled with the signed-in
  person's address, or empty.
- **Reports and CSV:** an empty cell where there is no email.
- **Audit:**
  - No new event types. `user.created` and `user.updated` already record the
    email as a before/after change, and NULL appears as `null`.
  - Changing the setting is audited like every S1 setting change.
  - All of these are written in the same transaction as the change, as
    today.
- **Templates:** no new script. The Email field's `required` attribute
  depends on whether the account may be without an email (setting on and
  local sign-in with a username). The server applies the same rule, so a
  hand-made post can't get around it.

## 5. Permissions and audit

- Nothing widens access. The change is to identity data only. Visibility
  and grants (D-085, D-090) don't use email.
- Only administrators with the directory permission can create or edit
  accounts, and only administrators can change the setting, as today.
- Setting a password and authenticator code stays a server command-line
  task. No admin page can set another person's password.
- `create-admin` keeps its `cli:create-admin` actor. The account's creation
  and credential reset are audited as today, including when there is no
  email.
- A failed local sign-in still records the typed name as
  `attempted_identifier`.

## 6. Tests

New tests, each failing on today's code:

1. **Migration and constraint:**
   - an account with neither email nor username is refused by the database;
   - one with only a username is accepted.
2. **`create_user` with no email**, then a local sign-in by username
   succeeds. Signing in with an empty identifier, or anything containing
   `@`, doesn't reach it.
3. **`update_user`:**
   - clearing the email of an account with a username works and is audited
     (`email`: value → null);
   - clearing it for an account without a username is refused.
4. **Last sign-in name:**
   - clearing the username of an account with no email is refused;
   - **Remove local sign-in** for such an account is refused.
5. **The setting:**
   - **Off (the default):**
     - clearing the email of an account with local sign-in is refused,
       including by a hand-made post;
     - `create-local-user` without `--email` stops and changes nothing.
   - **On:**
     - clearing the email of an account with local sign-in and a username
       works;
     - clearing it for an account without local sign-in is refused;
     - `create-local-user` without `--email` creates the account, with no
       administrator role.
   - **Off, then on, then off:** an account left without an email while it
     was on is unchanged and still signs in.
   - **A value in `config/pdms.toml`** wins and shows read-only.
   - **The New user form** still refuses a missing email whatever the
     setting.
6. **Warning:**
   - shown on Users and Email when the only active administrator has no
     email;
   - hidden once any active administrator has one;
   - not affected by inactive administrators or department-scoped admins.
7. **Notifications:**
   - a reminder to an account with no email gives an in-app delivery `sent`
     and an email delivery `skipped` with "no email address", and queues no
     mail job;
   - a delivery queued before the address was cleared is skipped at send
     time, not failed.
8. **`create-admin` and `create-local-user` logic:**
   - `create-admin` works with the setting off and creates an account with
     no email;
   - running it again with the same username resets that account;
   - a username and an email that belong to different accounts stop the
     command with nothing changed;
   - `create-local-user` resets an existing account's credentials without
     touching its roles, and never adds the administrator role.

   The shared function moves where it can be tested from
   `crates/pdms/tests/`. The CLI has no tests today (gap analysis §4.7), so
   this starts them.
9. **Web display:**
   - the user page of an account with no email shows "No email address";
   - the pickers show "Name (username)" for that account;
   - the deliveries log and the three reports don't break on it.
10. **Installer check in CI** (`tools/ci/install-admin-check.sh`, a new step
    in `.github/workflows/ci.yml`):
    - **How it works:**
      - runs `install.sh` unattended in a temporary copy of the repository;
      - puts a stub `docker` first on `PATH`, which records its arguments
        and answers the administrator count with `0`;
      - needs no Docker, database or network.
    - **Case 1**, `PDMS_INSTALL_ADMIN_EMAIL` unset: `create-admin` gets
      `--username sysadmin` and no `--email`.
    - **Case 2**, `PDMS_INSTALL_ADMIN_EMAIL=it-admin@example.org`: it gets
      `--email it-admin@example.org`.
    - **Case 3**, a second run on the same copy: no administrator is
      created again (`PDMS_ADMIN_CREATED`).
    - If `install.sh` needs a small change to run this way (for example, a
      way to skip the build step), the plan makes it. The change must not
      alter what a real installation does.
    - The script carries the license header (CLAUDE.md).

## 7. Documentation

- **ADMIN_GUIDE:**
  - "Break-glass local administrators": the example without `--email`, and
    reset by username.
  - "Sign-in page and usernames": an account without an email signs in only
    with its username, and can't lose it.
  - A new paragraph on **Allow accounts without an email address**: off by
    default; for special use; `pdms create-local-user`; clearing an email on
    the user page; what such an account can't do (mail, mentions); the
    warning.
  - Installer section: the optional email.
  - Notifications: such accounts get in-app notices only.
- **DECISIONS:** D-124, "Accounts without an email address: the break-glass
  administrator, and special-use accounts behind a setting". It records §2
  and §3, the setting and its default, and links the 2026-10-28 answer and
  §9.
- **ROADMAP:** §0.3 status, §0.6 column while in progress, §0.1 when done.
- **CHANGELOG:**
  - under [Unreleased]: "Added: the first administrator can be created
    without an email address; a setting allows other accounts without one";
  - under Upgrading: "nothing to do".
- **README / ARCHITECTURE:**
  - the `create-admin` line in ARCHITECTURE's command table, and a new
    `create-local-user` line;
  - the CI checks list, if the README has one.

## 8. Phases (the plan will detail them)

1. Migration `0017`. `Option` through `directory`, sessions, sync, reports
   and the web, with no behaviour change yet (every account still has an
   email). `.sqlx/` regenerated. Everything builds and passes.
2. The rules (§3) and mail skipping (§4), with their tests.
3. `create-admin`, `set-username` and `install.sh`, with the CLI tests and
   the installer check in CI.
4. The setting, `create-local-user`, clearing an email on the user page,
   the warning, labels and docs.

Each phase is one or more commits on `main` that build and pass on their own.

## 9. Answers (2026-12-21)

1. **Scope of "optional":** both. Email stays required by default. A setting
   (off by default) lets administrators make accounts without an email for
   special use. Only administrators can do so (§1.3, §1.4). The
   installer and `create-admin` make the break-glass administrator without
   one regardless (§1.2).
2. **Installer default:** agreed. There is no default email, and blank means
   none (§1.1).
3. **Warning:** Administration warns when every active administrator lacks
   an email address (§1.5).
4. **Installer test:** a small script check in CI (§6 item 10).
5. **How a special-use account gets local sign-in:** on the server's command
   line only, with the new `pdms create-local-user` (§1.2). No admin page
   sets another person's password. The New user form stays as it is, and
   the setting allows clearing an email on the user page (§1.4).
