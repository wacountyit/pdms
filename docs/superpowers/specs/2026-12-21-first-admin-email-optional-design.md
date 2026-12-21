# First administrator without an email address: design

- **Date:** 2026-12-21
- **Status:** draft, for the owner to review. Questions for the owner are in
  §9.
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
3. **Administration → Users → the user.**
   - The Email field is optional for an account that has a username and
     local sign-in, and shows "No email address" when it is empty.
   - Clearing the email is allowed only for such an account.
   - The **New user** form still requires an email. Those accounts are for
     people who sign in with Microsoft, and the address is how their
     account shows up in pickers and how mail reaches them.
4. **Signing in.** An account without an email signs in with its username.
   Nothing else changes on the sign-in page.
5. **Mail.** An account without an email gets in-app notifications only.
   Its email deliveries are recorded as **skipped**, with the reason
   "no email address", in the same way as "email is not configured" today.
   They show in the deliveries log and are never retried.
6. **Existing installs.** Nothing changes until an administrator clears an
   address or creates a new administrator without one. Upgrading needs no
   step.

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

## 3. Rules

1. **Who can be without an email:** an account with a username. The admin
   page also requires local sign-in for this (§1.3). Microsoft sign-in
   (auto-provisioning) and the Entra sync still require an address (they
   refuse or skip accounts without one today; that is unchanged).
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
   break-glass account, and the help text says so.

## 4. Code changes

Making the column nullable turns `email` into `Option<String>` in every
`sqlx::query!` that selects it. The compiler lists them all, and each is
fixed in one of two ways:

- **Can be NULL** (any account may be email-less): the field becomes
  `Option<String>`, and display uses a shared helper.
  - Covers the directory (`UserSummary`, `GroupMember`), sessions
    (`SessionUser`), the admin user pages, the deliveries log, the reports,
    and `create-admin` and `set-username`.
  - The helper is `user_label(name, email, username)`. It gives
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
  and the Entra and OIDC paths pass `Some`; only `create-admin` passes
  `None`. **`update_user`** takes `Option<&str>` and applies §3.
  - The 57 calls in tests change mechanically (`Some("…")`). The two test
    helpers keep their signatures.
- **`clean_email`** gains an optional variant: blank input means `None`, and
  a non-blank value is still checked.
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
- **Audit:** no new event types. `user.created` and `user.updated` already
  record the email as a before/after change, and NULL appears as `null`.
  This keeps the change-of-state audit in the same transaction as the
  change, as today.

## 5. Permissions and audit

- Nothing widens access. The change is to identity data only. Visibility
  and grants (D-085, D-090) don't use email.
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
   - clearing the email of an account with a username and local sign-in
     works and is audited (`email`: value → null);
   - clearing it for an account without a username is refused.
4. **Last sign-in name:**
   - clearing the username of an account with no email is refused;
   - **Remove local sign-in** for such an account is refused.
5. **Notifications:**
   - a reminder to an account with no email gives an in-app delivery `sent`
     and an email delivery `skipped` with "no email address", and queues no
     mail job;
   - a delivery queued before the address was cleared is skipped at send
     time, not failed.
6. **`create-admin` logic:**
   - creates an account with no email;
   - running it again with the same username resets that account;
   - a username and an email that belong to different accounts stop the
     command with nothing changed.

   The command's body moves into a function that can be tested from
   `crates/pdms/tests/`. The CLI has no tests today (gap analysis §4.7), so
   this starts them.
7. **Web:**
   - the user page of an account with no email shows "No email address",
     and saving it without an email works;
   - the pickers show "Name (username)" for that account;
   - the deliveries log and the three reports don't break on it.
8. **Installer:** a check in `tools/` or CI that `install.sh` with
   `PDMS_INSTALL_ADMIN_EMAIL` unset passes no `--email` to `create-admin`.
   Optional; see §9 item 4.

## 7. Documentation

- **ADMIN_GUIDE:**
  - "Break-glass local administrators": the example without `--email`, and
    reset by username.
  - "Sign-in page and usernames": an account without an email signs in only
    with its username, and can't lose it.
  - Installer section: the optional email.
  - Notifications: such accounts get in-app notices only.
- **DECISIONS:** D-124, "The break-glass administrator may have no email
  address". It records §2–§3 and links the 2026-10-28 answer.
- **ROADMAP:** §0.3 status, §0.6 column while in progress, §0.1 when done.
- **CHANGELOG:**
  - under [Unreleased]: "Added: the first administrator can be created
    without an email address";
  - under Upgrading: "nothing to do".
- **README / ARCHITECTURE:** the `create-admin` line in ARCHITECTURE's
  command table.

## 8. Phases (the plan will detail them)

1. Migration `0017`. `Option` through `directory`, sessions, sync, reports
   and the web, with no behaviour change yet (every account still has an
   email). `.sqlx/` regenerated. Everything builds and passes.
2. The rules (§3) and mail skipping (§4), with their tests.
3. `create-admin`, `set-username` and `install.sh`, with the CLI tests.
4. Admin page, labels and docs.

Each phase is one or more commits on `main` that build and pass on their own.

## 9. Questions for the owner

1. **Scope of "optional".** This draft makes email optional only for
   accounts with a username, and requires local sign-in for that on the
   admin page. The **New user** form still requires an email. Is that the
   intent, or should administrators also be able to create email-less
   accounts on the admin page?
2. **Installer default.** No default email (blank means none), instead of
   today's `admin@<domain>`. Agreed?
3. **Alerts for the break-glass account.** Today an administrator gets
   admin notices (a broken audit chain, SharePoint and Entra failures) by
   email as well as in PDMS. An email-less break-glass administrator would
   see them only after signing in. That is fine as long as at least one
   Microsoft-signed-in administrator exists. Should Administration warn
   when every active administrator lacks an email address?
4. **Installer test.** Worth a small script check in CI (§6 item 8), or is
   a manual run on the test server enough?
