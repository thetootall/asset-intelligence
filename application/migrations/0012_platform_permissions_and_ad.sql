-- Platform feature state only. No collection/evidence table or checkpoint changes.
CREATE SEQUENCE permission_policy_revision;
CREATE TABLE permission_policies (
    subject_type text NOT NULL CHECK (subject_type IN ('user','group')),
    subject text NOT NULL CHECK (subject = lower(subject) AND length(subject) BETWEEN 1 AND 320),
    permissions jsonb NOT NULL CHECK (jsonb_typeof(permissions)='array'),
    version bigint NOT NULL DEFAULT nextval('permission_policy_revision'),
    updated_by text NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY(subject_type,subject)
);
CREATE TABLE permission_changes (
    id bigserial PRIMARY KEY, occurred_at timestamptz NOT NULL DEFAULT now(),
    actor text NOT NULL, subject_type text NOT NULL, subject text NOT NULL,
    before_policy jsonb, after_policy jsonb, reason text NOT NULL
);
CREATE TABLE platform_ad_snapshot (
    singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
    sha256 text NOT NULL, metadata jsonb NOT NULL,
    imported_by text NOT NULL, imported_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE platform_ad_records (
    collection text NOT NULL CHECK(collection IN ('Records','CloudEvidence')),
    object_id text NOT NULL, ordinal bigint NOT NULL, data jsonb NOT NULL,
    PRIMARY KEY(collection,object_id)
);
CREATE INDEX platform_ad_records_order ON platform_ad_records(collection,ordinal);
