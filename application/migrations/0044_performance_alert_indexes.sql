-- The existing request audit is the durable performance alert queue.
CREATE INDEX access_events_performance ON access_events(occurred_at DESC,id DESC) WHERE duration_ms>=5000 OR status>=500;
CREATE INDEX access_events_actor_performance ON access_events(lower(actor),occurred_at DESC,id DESC) WHERE duration_ms>=5000 OR status>=500;
CREATE INDEX access_events_time ON access_events(occurred_at DESC,id DESC);
DO $migration$ DECLARE t record; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix||'_access_events')) IS NOT NULL THEN
   EXECUTE format('CREATE INDEX %I ON %I(occurred_at DESC,id DESC) WHERE duration_ms>=5000 OR status>=500',t.prefix||'_access_events_performance',t.prefix||'_access_events');
   EXECUTE format('CREATE INDEX %I ON %I(lower(actor),occurred_at DESC,id DESC) WHERE duration_ms>=5000 OR status>=500',t.prefix||'_access_events_actor_performance',t.prefix||'_access_events');
   EXECUTE format('CREATE INDEX %I ON %I(occurred_at DESC,id DESC)',t.prefix||'_access_events_time',t.prefix||'_access_events');
  END IF;
 END LOOP;
END $migration$;
