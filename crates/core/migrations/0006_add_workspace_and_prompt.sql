ALTER TABLE sessions ADD COLUMN workspace_root TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN system_prompt_override TEXT;
