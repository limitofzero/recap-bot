ALTER TABLE chats
    ADD COLUMN antispam_mode TEXT NOT NULL DEFAULT 'off'
        CONSTRAINT chats_antispam_mode_check CHECK (antispam_mode IN ('off', 'shadow', 'enforce'));

-- Everyone already known is trusted. trust_changed_at stays NULL until the antispam
-- flow changes the status for the first time.
ALTER TABLE chat_members
    ADD COLUMN trust_status TEXT NOT NULL DEFAULT 'trusted'
        CONSTRAINT chat_members_trust_status_check
        CHECK (trust_status IN ('pending_captcha', 'untrusted', 'trusted', 'banned')),
    ADD COLUMN trust_changed_at TIMESTAMPTZ;

-- One open captcha per member. Whoever deletes the row owns the outcome.
CREATE TABLE join_challenges (
    chat_id BIGINT NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
    user_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    answer INTEGER NOT NULL,
    -- NULL until the captcha message is sent.
    message_id BIGINT,
    -- Whether the bot muted the member, so that a mute set by an admin is never lifted.
    muted BOOLEAN NOT NULL DEFAULT FALSE,
    expires_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (chat_id, user_id)
);

CREATE INDEX idx_join_challenges_expires_at ON join_challenges(expires_at);

-- user_id has no foreign key: for mode_changed it is the admin, who may not be stored.
CREATE TABLE moderation_log (
    id BIGSERIAL PRIMARY KEY,
    chat_id BIGINT NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
    user_id BIGINT NOT NULL,
    action TEXT NOT NULL,
    mode TEXT NOT NULL,
    reason TEXT,
    confidence REAL,
    message_id BIGINT,
    message_text TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX idx_moderation_log_chat_created ON moderation_log(chat_id, created_at);
