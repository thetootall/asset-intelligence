-- Preserve every existing policy; allow explicitly assigned user additions.
ALTER TABLE permission_policies DROP CONSTRAINT permission_additive_group_only;
