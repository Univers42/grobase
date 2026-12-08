-- Migration 096: every tenant_databases mount row names the data plane that
-- dials it (H6, ADR 0089 RM10): 'internal' = plane 1, 'external' = plane 2,
-- the read-only, egress-fenced plane for customer databases on the internet.
--
-- WHY immutable: query-router routes on this column, and plane 2 is the only
-- plane fenced off from the private network. A row flipped to 'internal'
-- after registering an internet DSN would be dialled from plane 1, past the
-- fence. So the plane is set once, at INSERT, by the control plane's register
-- path, and the trigger below refuses every UPDATE that changes it, whoever
-- issues it. It never touches revision: 094's bump fires first (triggers run
-- in name order) and a refused UPDATE rolls back with it.
--
-- ADDITIVE: plane text NOT NULL DEFAULT 'internal'. Every existing row reads
-- 'internal' ⇒ routed exactly as before.
--
-- Idempotent (re-runnable): ADD COLUMN IF NOT EXISTS, OR REPLACE function,
-- DROP IF EXISTS + CREATE trigger. A no-op where the table does not exist (a
-- fresh DB gets the same DDL from adapterregistry/schema.go).
-- Gate: scripts/verify/m272-tenant-databases-plane.sh (runs the DOWN below).
--
-- DOWN (manual):
-- DROP TRIGGER IF EXISTS tenant_databases_plane_immutable ON public.tenant_databases;
-- DROP FUNCTION IF EXISTS public.tenant_databases_plane_immutable();
-- ALTER TABLE public.tenant_databases DROP COLUMN IF EXISTS plane;
-- DELETE FROM public.schema_migrations WHERE version = 96;
DO $$
BEGIN
  IF to_regclass('public.tenant_databases') IS NOT NULL THEN
    ALTER TABLE public.tenant_databases
      ADD COLUMN IF NOT EXISTS plane text NOT NULL DEFAULT 'internal' CHECK (plane IN ('internal', 'external'));

    CREATE OR REPLACE FUNCTION public.tenant_databases_plane_immutable()
    RETURNS trigger LANGUAGE plpgsql AS $fn$
    BEGIN
      IF NEW.plane IS DISTINCT FROM OLD.plane THEN
        RAISE EXCEPTION 'tenant_databases.plane is immutable (mount %)', OLD.id;
      END IF;
      RETURN NEW;
    END;
    $fn$;

    DROP TRIGGER IF EXISTS tenant_databases_plane_immutable ON public.tenant_databases;
    CREATE TRIGGER tenant_databases_plane_immutable
      BEFORE UPDATE ON public.tenant_databases
      FOR EACH ROW EXECUTE FUNCTION public.tenant_databases_plane_immutable();
  END IF;
END $$;

INSERT INTO public.schema_migrations (version, name)
SELECT 96, '096_tenant_databases_plane'
WHERE NOT EXISTS (SELECT 1 FROM public.schema_migrations WHERE version = 96);
