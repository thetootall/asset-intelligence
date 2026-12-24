-- Derived policy only: source evidence and completed collection generations are unchanged.
CREATE FUNCTION public.jamf_version_at_least(actual text, minimum text) RETURNS boolean
LANGUAGE plpgsql IMMUTABLE AS $fn$
DECLARE a numeric[]; b numeric[]; n integer;
BEGIN
 IF actual IS NULL OR minimum IS NULL OR length(actual)>80 OR length(minimum)>80
 OR actual !~ '^[0-9]+(\.[0-9]+)*$' OR minimum !~ '^[0-9]+(\.[0-9]+)*$' THEN RETURN NULL; END IF;
 a:=string_to_array(actual,'.')::numeric[]; b:=string_to_array(minimum,'.')::numeric[];
 IF EXISTS(SELECT 1 FROM unnest(a||b) v WHERE v>18446744073709551615) THEN RETURN NULL; END IF;
 n:=greatest(cardinality(a),cardinality(b));
 WHILE cardinality(a)<n LOOP a:=array_append(a,0); END LOOP;
 WHILE cardinality(b)<n LOOP b:=array_append(b,0); END LOOP;
 RETURN a>=b;
END $fn$;

CREATE FUNCTION public.jamf_readiness(body jsonb,rules jsonb,apps jsonb,at_time timestamptz) RETURNS jsonb
LANGUAGE plpgsql IMMUTABLE AS $fn$
DECLARE checks jsonb:='[]'; requirement record; name text; pass boolean; state text; actual jsonb; expected jsonb; observed timestamptz; overall text;
BEGIN
 FOR name,actual,expected IN SELECT * FROM (VALUES
 ('Operating system',body->'OsVersion',rules->'minimum_os'),
 ('Boot storage',body->'FreeStorageSpaceInBytes',rules->'minimum_free_bytes'),
 ('Inventory freshness',body->'InventoryReportDate',rules->'maximum_inventory_age_hours'),
 ('Jamf management',body->'Managed',CASE WHEN rules->'require_managed'='true'::jsonb THEN 'true'::jsonb END),
 ('FileVault',body->'IsEncrypted',CASE WHEN rules->'require_filevault'='true'::jsonb THEN 'true'::jsonb END),
 ('Battery health',body->'BatteryHealth',CASE WHEN rules->'require_healthy_battery'='true'::jsonb THEN 'true'::jsonb END)
 ) fields(name,actual,expected) WHERE fields.expected IS NOT NULL AND fields.expected<>'null'::jsonb LOOP
   pass:=NULL; state:=NULL;
   IF name='Operating system' THEN pass:=public.jamf_version_at_least(actual#>>'{}',expected#>>'{}');
   ELSIF name='Boot storage' AND jsonb_typeof(actual)='number' THEN pass:=(actual#>>'{}')::numeric >= (expected#>>'{}')::numeric;
   ELSIF name='Inventory freshness' AND jsonb_typeof(actual)='string' THEN
     BEGIN observed:=(actual#>>'{}')::timestamptz; pass:=observed<=at_time AND at_time-observed<=make_interval(hours=>(expected#>>'{}')::integer); EXCEPTION WHEN invalid_datetime_format OR datetime_field_overflow THEN pass:=NULL; END;
   ELSIF name IN ('Jamf management','FileVault') AND jsonb_typeof(actual)='boolean' THEN pass:=(actual#>>'{}')::boolean;
   ELSIF name='Battery health' THEN
     IF body->>'BatteryApplicability'='Not applicable' THEN state:='Not applicable';
     ELSIF actual='"NORMAL"'::jsonb THEN pass:=true;
     ELSIF actual IN ('"SERVICE_RECOMMENDED"'::jsonb,'"NON_GENUINE"'::jsonb) THEN pass:=false; END IF;
   END IF;
   state:=coalesce(state,CASE WHEN pass THEN 'Ready' WHEN NOT pass THEN 'Needs attention' ELSE 'Unknown' END);
   checks:=checks||jsonb_build_array(jsonb_build_object('name',name,'status',state,'observed',actual,'required',expected));
 END LOOP;
 FOR requirement IN SELECT key,value FROM jsonb_each_text(coalesce(rules->'applications','{}')) LOOP
   SELECT CASE WHEN count(*)=0 THEN false WHEN bool_or(public.jamf_version_at_least(a->>'version',requirement.value)) THEN true
    WHEN bool_or(public.jamf_version_at_least(a->>'version',requirement.value) IS NULL) THEN NULL ELSE false END INTO pass
    FROM jsonb_array_elements(coalesce(apps,'[]')) a WHERE a->>'bundleId'=requirement.key;
   checks:=checks||jsonb_build_array(jsonb_build_object('name','Application '||requirement.key,'status',CASE WHEN pass THEN 'Ready' WHEN NOT pass THEN 'Needs attention' ELSE 'Unknown' END,'required',requirement.value));
 END LOOP;
 overall:=CASE WHEN checks='[]'::jsonb THEN 'Unknown'
 WHEN EXISTS(SELECT 1 FROM jsonb_array_elements(checks) c WHERE c->>'status'='Needs attention') THEN 'Needs attention'
 WHEN EXISTS(SELECT 1 FROM jsonb_array_elements(checks) c WHERE c->>'status'='Unknown') THEN 'Unknown'
 ELSE 'Ready' END;
 RETURN jsonb_build_object('status',overall,'rule_version',coalesce(rules->'version','0'::jsonb),'evaluated_at',at_time,'checks',checks);
END $fn$;
