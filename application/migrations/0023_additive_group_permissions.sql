-- Existing policies remain restrictive; new group policies may explicitly supplement role access.
ALTER TABLE permission_policies ADD COLUMN additive boolean NOT NULL DEFAULT false;
ALTER TABLE permission_policies ADD CONSTRAINT permission_additive_group_only CHECK (NOT additive OR subject_type='group');
ALTER TABLE permission_changes ADD COLUMN before_additive boolean;
ALTER TABLE permission_changes ADD COLUMN after_additive boolean;
