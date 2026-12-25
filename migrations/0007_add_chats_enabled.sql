-- Chats known at this point keep working, new ones are off until enabled by hand.
ALTER TABLE chats ADD COLUMN enabled BOOLEAN NOT NULL DEFAULT TRUE;
ALTER TABLE chats ALTER COLUMN enabled SET DEFAULT FALSE;
