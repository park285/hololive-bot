		DO $fixture$
		DECLARE name text;
		BEGIN
			PERFORM pg_advisory_xact_lock(hashtext('hololive-dbtest:fixture-roles'));
			FOREACH name IN ARRAY ARRAY['hololive_runtime', 'hololive_alarm_worker', 'hololive_scraper',
				'hololive_collector_a', 'hololive_collector_b', 'hololive_collector_c', 'hololive_collector_d', 'hololive_collector_unbound'] LOOP
				IF to_regrole(name) IS NULL THEN
					EXECUTE format('CREATE ROLE %I NOLOGIN', name);
				END IF;
			END LOOP;
			IF NOT EXISTS (SELECT FROM pg_auth_members WHERE roleid = 'hololive_scraper'::regrole
				AND member = 'hololive_collector_unbound'::regrole AND NOT inherit_option) THEN
				GRANT hololive_scraper TO hololive_collector_unbound WITH INHERIT FALSE;
			END IF;
		END
		$fixture$
