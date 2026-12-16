-- v2.8 lists every channel for Owners, including private channels. Keep
-- the entire DM graph out of those tables, even during a rollback.
-- Map monotonic SQLite sequences into the negative JSON-safe range so the
-- shared chat methods can address either kind of message by id alone.
CREATE TABLE IF NOT EXISTS direct_channels (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    id INTEGER GENERATED ALWAYS AS (sequence - 9007199254740992) UNIQUE CHECK (id < 0),
    created_at INTEGER NOT NULL,
    name TEXT,
    -- Groups never have a pair key, even after everyone but two leaves.
    user_low INTEGER REFERENCES users(id) ON DELETE CASCADE,
    user_high INTEGER REFERENCES users(id) ON DELETE CASCADE,
    CHECK ((user_low IS NULL AND user_high IS NULL) OR
           (user_low IS NOT NULL AND user_high IS NOT NULL AND user_low < user_high AND name IS NULL)),
    UNIQUE (user_low, user_high)
);

CREATE TABLE IF NOT EXISTS channel_members (
    channel_id INTEGER NOT NULL REFERENCES direct_channels(id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    -- Keep this high-water mark even if the author deletes the message.
    last_read_message_id INTEGER,
    PRIMARY KEY (channel_id, user_id)
);
CREATE INDEX IF NOT EXISTS memberships_by_user ON channel_members(user_id, channel_id);

-- The last participant can also disappear through account deletion on v2.8.
CREATE TRIGGER IF NOT EXISTS drop_empty_group AFTER DELETE ON channel_members
WHEN NOT EXISTS (SELECT 1 FROM channel_members WHERE channel_id = OLD.channel_id)
BEGIN
    DELETE FROM direct_channels WHERE id = OLD.channel_id AND user_low IS NULL;
END;

CREATE TABLE IF NOT EXISTS direct_blocks (
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    blocked_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    CHECK (user_id != blocked_id),
    PRIMARY KEY (user_id, blocked_id)
);

CREATE TABLE IF NOT EXISTS direct_messages (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    id INTEGER GENERATED ALWAYS AS (sequence - 9007199254740992) UNIQUE CHECK (id < 0),
    channel_id INTEGER NOT NULL REFERENCES direct_channels(id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    content TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER
);
CREATE INDEX IF NOT EXISTS direct_history ON direct_messages(channel_id, created_at, id);
CREATE INDEX IF NOT EXISTS direct_unread ON direct_messages(channel_id, id, user_id);
CREATE INDEX IF NOT EXISTS direct_by_author ON direct_messages(user_id, channel_id);

CREATE TABLE IF NOT EXISTS direct_reactions (
    message_id INTEGER NOT NULL REFERENCES direct_messages(id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    emoji TEXT NOT NULL,
    file_id INTEGER REFERENCES files(id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (message_id, user_id, emoji)
);
CREATE INDEX IF NOT EXISTS direct_by_reactor ON direct_reactions(user_id, message_id);
