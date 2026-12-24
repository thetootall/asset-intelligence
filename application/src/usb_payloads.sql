CREATE TABLE source_usb_payloads (
 tenant_id text NOT NULL, hash text NOT NULL CHECK(length(hash)=64),
 payload jsonb NOT NULL CHECK(jsonb_typeof(payload)='object'),
 PRIMARY KEY(tenant_id,hash)
);
