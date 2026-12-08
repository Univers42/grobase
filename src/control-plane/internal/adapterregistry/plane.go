package adapterregistry

import (
	"fmt"
	"net/url"
	"os"
	"strings"
)

// H6 (ADR 0089): tenant_databases.plane names the data plane that dials a
// mount. 'external' rows go to plane 2, the read-only plane fenced off from the
// private network; every other row stays on plane 1. The plane is written once,
// by RegisterExternal, and never by a request body (RM11).
const (
	planeInternal = "internal"
	planeExternal = "external"
)

const (
	// ErrExternalPlaneOff refuses an external register while H6_EXTERNAL_PLANE is off.
	ErrExternalPlaneOff adapterregistryErr = "external data plane is not enabled"
	// ErrEngineNotAllowedExternal refuses an engine plane 2 does not dial.
	ErrEngineNotAllowedExternal adapterregistryErr = "engine not allowed on the external data plane"
	// ErrDynamoStaticKeysRequired refuses a dynamodb DSN without access_key and secret_key:
	// plane 2 has no instance role to fall back on.
	ErrDynamoStaticKeysRequired adapterregistryErr = "external dynamodb needs access_key and secret_key in the DSN"
	// ErrRedisTLSNotSupported refuses rediss://, which plane 2 does not dial.
	ErrRedisTLSNotSupported adapterregistryErr = "external redis must use redis://, rediss:// is not supported"
)

// externalPlaneEnabled is true only for H6_EXTERNAL_PLANE=on, read per call so
// the flag flips without a restart.
func externalPlaneEnabled() bool { return os.Getenv("H6_EXTERNAL_PLANE") == "on" }

// externalEngineAllowed mirrors data-plane-server role.rs external_engine_allowed;
// mssql needs the same opt-in plane 2 does (H6_EXTERNAL_MSSQL=1 here).
func externalEngineAllowed(engine string) bool {
	switch engine {
	case "postgresql", "cockroachdb", "mysql", "mariadb", "redis", "dynamodb":
		return true
	case "mssql":
		return os.Getenv("H6_EXTERNAL_MSSQL") == "1"
	}
	return false
}

// validateExternal applies plane 2's dial policy at register time. Errors name
// the engine, never the DSN.
//
// Caveat: a cred-ref mount's DSN is resolved by the data plane at dial time, so
// the redis and dynamodb DSN checks pass it here; plane 2 refuses it on dial.
func validateExternal(req RegisterDatabaseRequest) error {
	if !externalEngineAllowed(req.Engine) {
		return fmt.Errorf("%w: %q", ErrEngineNotAllowedExternal, req.Engine)
	}
	dsn := req.ConnectionString
	if dsn == "" {
		return nil
	}
	switch req.Engine {
	case "redis":
		if !strings.HasPrefix(strings.ToLower(dsn), "redis://") {
			return ErrRedisTLSNotSupported
		}
	case "dynamodb":
		u, err := url.Parse(dsn)
		if err != nil || u.Query().Get("access_key") == "" || u.Query().Get("secret_key") == "" {
			return ErrDynamoStaticKeysRequired
		}
	}
	return nil
}

// withPlane names the plane on /connect for an external mount only, so an
// internal mount's body is byte-identical to before H6 (RM16).
func withPlane(result ConnectionResult, row mountRow) ConnectionResult {
	if row.plane == planeExternal {
		result.Plane = planeExternal
	}
	return result
}
