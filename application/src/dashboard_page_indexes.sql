CREATE INDEX endpoint_device_grid_idx ON endpoint_device_index(public.sam_grid_sort(data->>'name'),endpoint_id);
CREATE INDEX endpoint_release_grid_idx ON endpoint_releases(public.sam_grid_sort(data->>'name'),release_id);
CREATE INDEX collection_changes_run_page ON collection.changes(run_id,id);
