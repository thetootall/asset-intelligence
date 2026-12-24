WITH entra AS MATERIALIZED (
 SELECT e.object_id,e.tenant_id,e.data,(SELECT count(*) FROM source_device_profiles same WHERE same.retired_at IS NULL AND same.source_id='entra_devices' AND same.collection='Resources' AND same.tenant_id=e.tenant_id AND lower(same.data->>'DeviceId')=lower(e.data->>'DeviceId')) AS matches
 FROM source_device_profiles e WHERE e.retired_at IS NULL AND e.source_id='entra_devices' AND e.collection='Resources'
), linked AS MATERIALIZED (
 SELECT e.object_id AS endpoint_id,r.row_id,r.tenant_id,r.source_id,r.object_id,r.data,r.software_count
 FROM source_device_profiles r JOIN entra e ON e.matches=1 AND r.tenant_id=e.tenant_id AND nullif(lower(e.data->>'DeviceId'),'00000000-0000-0000-0000-000000000000')=
 lower(CASE r.source_id WHEN 'intune_devices' THEN r.data->>'AzureADDeviceId' ELSE r.data->>'AadDeviceId' END)
 WHERE r.retired_at IS NULL AND r.source_id IN ('intune_devices','defender_devices') AND r.collection='Resources'
), feeds AS (
 SELECT endpoint_id,count(*) FILTER(WHERE source_id='intune_devices') AS ni,count(*) FILTER(WHERE source_id='defender_devices') AS nd,
 (jsonb_agg(data-'InstalledSoftware'-'SoftwareInventory' ORDER BY object_id) FILTER(WHERE source_id='intune_devices'))->0 AS i,
 (jsonb_agg(data-'InstalledSoftware'-'SoftwareInventory' ORDER BY object_id) FILTER(WHERE source_id='defender_devices'))->0 AS d
 FROM linked GROUP BY endpoint_id
), primary_users AS (
 SELECT l.endpoint_id,string_agg(DISTINCT coalesce(u->>'userPrincipalName',u->>'displayName'),', ' ORDER BY coalesce(u->>'userPrincipalName',u->>'displayName')) AS names
 FROM linked l CROSS JOIN LATERAL jsonb_array_elements(coalesce(l.data->'PrimaryUsers','[]')) u WHERE l.source_id='intune_devices' GROUP BY l.endpoint_id
), devices AS MATERIALIZED (
 SELECT jsonb_build_object('id',e.object_id,'name',e.data->>'DisplayName','device_id',e.data->>'DeviceId',
 'manufacturer',coalesce(CASE WHEN f.ni=1 THEN nullif(f.i->>'Manufacturer','') END,nullif(e.data->>'Manufacturer','')),
 'model',coalesce(CASE WHEN f.ni=1 THEN nullif(f.i->>'Model','') END,nullif(e.data->>'Model','')),
 'serial',CASE WHEN f.ni=1 THEN nullif(f.i->>'SerialNumber','') END,
 'storage_total_bytes',CASE WHEN f.ni=1 AND (f.i->>'TotalStorageSpaceInBytes')::numeric>0 THEN (f.i->>'TotalStorageSpaceInBytes')::numeric END,
 'storage_used_bytes',CASE WHEN f.ni=1 AND (f.i->>'TotalStorageSpaceInBytes')::numeric>0 AND (f.i->>'FreeStorageSpaceInBytes')::numeric BETWEEN 0 AND (f.i->>'TotalStorageSpaceInBytes')::numeric THEN (f.i->>'TotalStorageSpaceInBytes')::numeric-(f.i->>'FreeStorageSpaceInBytes')::numeric END,
 'ram_bytes',CASE WHEN f.ni=1 AND (f.i->>'PhysicalMemoryInBytes')::numeric>0 THEN (f.i->>'PhysicalMemoryInBytes')::numeric END,
 'os',coalesce(nullif(e.data->>'OperatingSystem',''),CASE WHEN f.ni=1 THEN nullif(f.i->>'OperatingSystem','') END),
 'os_version',coalesce(nullif(e.data->>'OperatingSystemVersion',''),CASE WHEN f.ni=1 THEN nullif(f.i->>'OsVersion','') END),
 'ownership',CASE WHEN f.ni=1 THEN f.i->>'ManagedDeviceOwnerType' END,
 'category',CASE WHEN f.ni=1 THEN nullif(f.i->>'DeviceCategoryDisplayName','') END,
 'primary_users',p.names,
 'registered_owners',(SELECT string_agg(coalesce(u->>'userPrincipalName',u->>'displayName'),', ') FROM jsonb_array_elements(coalesce(e.data->'RegisteredOwners','[]')) u),
 'compliance',CASE WHEN f.ni=1 THEN f.i->>'ComplianceState' END,'encrypted',CASE WHEN f.ni=1 THEN f.i->'IsEncrypted' END,
 'intune_records',coalesce(f.ni,0),'defender_records',coalesce(f.nd,0),
 'health',CASE WHEN f.nd=1 THEN f.d->>'HealthStatus' END,'risk',CASE WHEN f.nd=1 THEN f.d->>'RiskScore' END,
 'exposure',CASE WHEN f.nd=1 THEN f.d->>'ExposureLevel' END,'onboarding',CASE WHEN f.nd=1 THEN f.d->>'OnboardingStatus' END,
 'last_sync',CASE WHEN f.ni=1 THEN f.i->>'LastSyncDateTime' END,'last_seen',CASE WHEN f.nd=1 THEN f.d->>'LastSeen' END,
 'registration_date',e.data->>'RegistrationDateTime','enabled',e.data->'AccountEnabled',
 'coverage',CASE WHEN f.ni>0 AND f.nd>0 THEN 'Intune and Defender' WHEN f.ni>0 THEN 'Intune only' WHEN f.nd>0 THEN 'Defender only' ELSE 'Entra only' END) AS data
 FROM entra e LEFT JOIN feeds f ON f.endpoint_id=e.object_id LEFT JOIN primary_users p ON p.endpoint_id=e.object_id
) SELECT data FROM devices