# Recap Bot

Telegram-бот на Rust для сохранения сообщений в чатах и (скоро) генерации саммари по запросу.

## Stack

- **Rust 1.95+** with **Tokio** async runtime
- **[teloxide](https://github.com/teloxide/teloxide)** — Telegram Bot API client
- **[sqlx](https://github.com/launchbadge/sqlx)** + **Postgres 16** — message storage, compile-time checked queries
- **[axum](https://github.com/tokio-rs/axum)** — health + metrics HTTP endpoints
- **[metrics](https://crates.io/crates/metrics)** + **Prometheus** — RED-style observability

## Architecture

Layered architecture: thin handlers → services orchestrate → repositories / clients do IO.

```
src/
├── main.rs              # composition root: build pool, dispatcher, run
├── app.rs               # AppState — wired dependencies passed via dptree
│
├── handlers/            # Telegram update handlers (thin)
│   ├── mod.rs
│   └── message.rs       # generic message handler — calls services::messages::save
│
├── services/            # business logic, framework-agnostic
│   ├── mod.rs
│   ├── messages.rs      # save(): extract fields → upsert chat → upsert message
│   └── moderation/      # antispam: pure decisions, service, Telegram/storage traits
│
├── repositories/        # SQL only (sqlx queries)
│   ├── mod.rs
│   ├── chats.rs         # upsert chat
│   └── messages.rs      # upsert message
│
├── domain/              # plain types (Message DTOs, Command enum)
├── errors.rs            # AppError enum (thiserror)
├── health/              # /health + /metrics axum router
└── ...                  # future: clients/ (z.ai), handlers/commands/ (recap)
```

**Dependency rule**: handlers → services → repositories / clients. Never the other way around.

## Local development

### Prerequisites

- Rust toolchain (`rustup` install)
- Docker (for local Postgres)
- A **dev** Telegram bot token from [@BotFather](https://t.me/botfather) (do NOT reuse a production token — see "Telegram long-polling" below)

### Quick start

```bash
# 1. Postgres
docker compose up -d postgres

# 2. Env vars
cp .env.example .env
# Edit .env: put your dev TELOXIDE_TOKEN; DATABASE_URL is fine as-is
$EDITOR .env

# 3. Run
cargo run
```

The bot:
- Connects to Postgres on `localhost:5432`
- Runs migrations from `./migrations`
- Exposes `/health` and `/metrics` on `:8080`
- Connects to Telegram via long-polling

### Telegram long-polling note

⚠️ **Only one client can poll a bot token at a time.** If you run a copy locally AND in production with the same token, they fight ("TerminatedByOtherGetUpdates"). Always use a **separate dev bot** for local work.

### Useful commands

```bash
cargo check                                   # fast type check
cargo clippy --all-targets --all-features     # lints (fails CI if warnings)
cargo fmt                                     # format
cargo sqlx prepare -- --bin recap-bot         # refresh .sqlx offline cache after SQL changes
```

## Enabling a chat

The bot is **off by default** in every new chat (groups and DMs alike): it saves nothing, replies to nothing and spends no LLM tokens there. The first message it receives from a new chat only adds a row to `chats` with `enabled = false`.

```sql
-- find the chat
SELECT id, title, enabled, created_at FROM chats ORDER BY created_at DESC;

-- enable / disable it
UPDATE chats SET enabled = TRUE  WHERE id = -1001234567890;
UPDATE chats SET enabled = FALSE WHERE id = -1001234567890;
```

The change applies from the next message, no restart needed. For DMs the chat id equals the user id and the title is empty.

## Antispam

Screens accounts that join a group. Off by default; a chat admin switches it on, in a chat that is already [enabled](#enabling-a-chat):

| Command (admins only) | Effect |
|---|---|
| `/antispam` | show the current mode |
| `/antispam off` | no screening |
| `/antispam shadow` | evaluate newcomers and log the verdicts, nothing visible happens in the chat |
| `/antispam enforce` | captcha, then bans for spam |
| `/unban <id \| @username>` | lift the ban and never screen this member again |

The bot must be a chat **administrator** in both modes: Telegram reports joins only to admins. `enforce` works only in supergroups and also needs the rights to **ban users** and **delete messages**. `/antispam` names what is missing.

### What happens to a newcomer

1. **Captcha** (`enforce` only). The joiner is muted, their messages are deleted, and they get one attempt and 2 minutes to answer. Otherwise they are kicked, but can rejoin and try again.
2. **First message.** A text or caption is checked by the LLM: one call per message until the member is trusted.

| First message | `enforce` | `shadow` |
|---|---|---|
| normal text | member becomes trusted, message is handled as usual | same |
| spam, confidence ≥ 0.8 | deleted, member banned for good | logged, member becomes trusted |
| photo, video, GIF or document without text | deleted, member banned for good, no LLM call | logged, member becomes trusted |
| spam with lower confidence, LLM error or 15 s timeout, sticker, voice, poll and so on | stays in the chat, but is not saved or handled; the next message is checked again | handled as usual; the next message is checked again |

For 24 hours after a member passes this check, the text of their **edits** is checked too, and an edit into spam leads to a ban. Members trusted by an admin (added, promoted or unbanned) are exempt. Spam sent **on behalf of a channel** is deleted and the channel is banned; every such message costs an LLM call.

Not screened: bots, people added by a chat admin, members the bot already knew, anonymous admins, posts from the linked channel. Switching `enforce` off lets in everyone who is still solving a captcha.

### Moderation log

Every decision and every failed Telegram request (`action_failed`) is written to `moderation_log`.

```sql
-- recent bans (for a channel, user_id is the channel id)
SELECT created_at, user_id, action, reason, confidence, message_text
FROM moderation_log
WHERE chat_id = -1001234567890 AND action IN ('spam_banned', 'media_banned')
ORDER BY created_at DESC
LIMIT 50;

-- who would have been banned: review before switching from shadow to enforce
SELECT created_at, user_id, action, reason, confidence, message_text
FROM moderation_log
WHERE chat_id = -1001234567890
  AND mode = 'shadow'
  AND action IN ('spam_detected', 'media_detected', 'spam_suspected')
ORDER BY created_at DESC;

-- is anything broken
SELECT action, reason, COUNT(*)
FROM moderation_log
WHERE action IN ('action_failed', 'classifier_error') AND created_at > NOW() - INTERVAL '1 day'
GROUP BY action, reason
ORDER BY COUNT(*) DESC;
```

### Known limits

- Pictures are not looked at, only their captions. Polls, contacts, stickers and quoted messages are not checked either.
- Only the first 2000 characters of a text are checked.
- A spammer who starts with a harmless message is trusted; later new messages are not checked.
- An edit of a trusted member that leaves a picture without text is not acted upon.
- Updates of one chat are handled one by one, so a slow LLM delays that chat by up to 15 s per checked message.
- `/unban` works for members only. A banned channel is unbanned in the Telegram chat settings.
- If the bot loses its admin rights, joins silently stop being screened.

## Migrations

```bash
# install once
cargo install sqlx-cli --no-default-features --features postgres

# add a new migration
sqlx migrate add <name>

# run pending migrations
sqlx migrate run

# revert latest
sqlx migrate revert
```

Migrations live in `./migrations` and run automatically on bot startup (`migrate!()` macro).

## Observability

- **`/health`** — HTTP `GET`, returns 200 if `SELECT 1` against Postgres passes, 503 otherwise. Used by Kubernetes readiness probe.
- **`/metrics`** — Prometheus exposition format. Scraped by `kube-prometheus-stack` Prometheus via `ServiceMonitor`.

### Current metrics

| Metric | Type | Labels |
|---|---|---|
| `bot_messages_received_total` | counter | — |
| `bot_moderation_actions_total` | counter | `action` — same values as `moderation_log.action` |
| `bot_db_query_seconds` | histogram (summary) | `operation` ∈ `{insert_chat, insert_message}` |

## Deployment

Production deploy targets a single-node **k3s** cluster. CI/CD lives in `.github/workflows/`:

- **`ci.yml`** — lint, tests, dependency audit + sqlx offline cache check on every PR / push to main
- **`build-image.yml`** — build & push Docker image to GHCR on push to main
- **`deploy.yml`** — applies k8s manifests via SSH, rolls out the Deployment

Kubernetes manifests in `.github/k8s/`:

```
.github/k8s/
├── namespace.yaml           # recap-bot namespace
├── postgres.yaml            # Headless Service + StatefulSet (10Gi PVC)
├── deployment.yaml          # bot Deployment (1 replica, probes, resources)
├── service.yaml             # ClusterIP Service (for Prometheus to scrape /metrics)
└── service-monitor.yaml     # Prometheus Operator CRD
```

Required GitHub Secrets (in `production` environment):

| Secret | Use |
|---|---|
| `SERVER_HOST` | k3s node public IP |
| `SERVER_USER` | SSH user on the server |
| `SERVER_SSH_KEY` | private key (matches deploy key in `authorized_keys`) |
| `POSTGRES_PASSWORD` | random 24-char password, set once |
| `TELOXIDE_TOKEN` | production bot token |

## License

(Add your license here)
