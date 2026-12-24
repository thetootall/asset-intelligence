CREATE TABLE source_device_software_state (
 source_id text NOT NULL REFERENCES source_documents(id) ON DELETE CASCADE,
 tenant_id text NOT NULL,device_id text NOT NULL,digest text NOT NULL,
 PRIMARY KEY(source_id,tenant_id,device_id)
);
CREATE TRIGGER device_software_state_insert AFTER INSERT ON source_records REFERENCING NEW TABLE new_rows FOR EACH STATEMENT EXECUTE FUNCTION public.invalidate_device_software_state();
CREATE TRIGGER device_software_state_update AFTER UPDATE ON source_records REFERENCING OLD TABLE old_rows NEW TABLE new_rows FOR EACH STATEMENT EXECUTE FUNCTION public.invalidate_device_software_state();
CREATE TRIGGER device_software_state_delete AFTER DELETE ON source_records REFERENCING OLD TABLE old_rows FOR EACH STATEMENT EXECUTE FUNCTION public.invalidate_device_software_state();
