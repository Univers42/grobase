package adapterregistry

import (
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"testing"

	"github.com/dlesieur/mini-baas/control-plane/internal/packages"
	"github.com/dlesieur/mini-baas/control-plane/internal/serviceauth"
)

func TestExternalPlaneFlagIsOnOnlyForExactOn(t *testing.T) {
	for value, want := range map[string]bool{"": false, "off": false, "ON": false, "1": false, "true": false, "on": true} {
		t.Setenv("H6_EXTERNAL_PLANE", value)
		if got := externalPlaneEnabled(); got != want {
			t.Fatalf("H6_EXTERNAL_PLANE=%q: enabled = %v, want %v", value, got, want)
		}
	}
}

// Mirrors data-plane-server role.rs external_engine_allowed.
func TestExternalEngineAllowed(t *testing.T) {
	t.Setenv("H6_EXTERNAL_MSSQL", "")
	for _, engine := range []string{"postgresql", "cockroachdb", "mysql", "mariadb", "redis", "dynamodb"} {
		if !externalEngineAllowed(engine) {
			t.Fatalf("%s refused", engine)
		}
	}
	for _, engine := range []string{"mongodb", "sqlite", "http", "mssql", ""} {
		if externalEngineAllowed(engine) {
			t.Fatalf("%s allowed", engine)
		}
	}
	t.Setenv("H6_EXTERNAL_MSSQL", "1")
	if !externalEngineAllowed("mssql") {
		t.Fatal("mssql refused with H6_EXTERNAL_MSSQL=1")
	}
}

func TestValidateExternalRefusesWithoutEchoingTheDSN(t *testing.T) {
	t.Setenv("H6_EXTERNAL_MSSQL", "")
	cases := []struct {
		engine, dsn string
		want        error
	}{
		{"mongodb", "mongodb://u:" + canary + "@db.example.com/x", ErrEngineNotAllowedExternal},
		{"sqlite", "/tmp/" + canary + ".db", ErrEngineNotAllowedExternal},
		{"redis", "rediss://:" + canary + "@cache.example.com:6380", ErrRedisTLSNotSupported},
		{"redis", "REDISS://:" + canary + "@cache.example.com:6380", ErrRedisTLSNotSupported},
		{"dynamodb", "dynamodb://aws?region=eu-west-1&secret_key=" + canary, ErrDynamoStaticKeysRequired},
		{"dynamodb", "dynamodb://aws?region=eu-west-1", ErrDynamoStaticKeysRequired},
		{"dynamodb", "::%zz" + canary, ErrDynamoStaticKeysRequired},
	}
	for _, tc := range cases {
		err := validateExternal(RegisterDatabaseRequest{Engine: tc.engine, ConnectionString: tc.dsn})
		if !errors.Is(err, tc.want) {
			t.Fatalf("%s %q: err = %v, want %v", tc.engine, tc.dsn, err, tc.want)
		}
		if strings.Contains(err.Error(), canary) {
			t.Fatalf("%s: error echoes the DSN: %v", tc.engine, err)
		}
	}
	for _, ok := range []RegisterDatabaseRequest{
		{Engine: "postgresql", ConnectionString: "postgresql://u:p@db.example.com/x"},
		{Engine: "redis", ConnectionString: "redis://:p@cache.example.com:6379"},
		{Engine: "dynamodb", ConnectionString: "dynamodb://aws?region=eu-west-1&access_key=AK&secret_key=SK"},
		// Caveat-backed: a cred-ref DSN is resolved at dial time, so plane 2 checks it.
		{Engine: "redis", CredentialRef: CredentialRefInput{Provider: "vault", Reference: "kv/r"}},
	} {
		if err := validateExternal(ok); err != nil {
			t.Fatalf("%s refused: %v", ok.Engine, err)
		}
	}
}

func TestBuildMountRowWritesPlaneOnlyForExternal(t *testing.T) {
	req := RegisterDatabaseRequest{Engine: "postgresql", Name: "n"}
	internal, err := buildMountRow(mountInsert{userID: "u", req: req})
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(strings.Join(internal.cols, " "), "plane") {
		t.Fatalf("an internal row names plane (RM16 parity): %v", internal.cols)
	}
	external, err := buildMountRow(mountInsert{userID: "u", req: req, plane: planeExternal})
	if err != nil {
		t.Fatal(err)
	}
	last := len(external.cols) - 1
	if external.cols[last] != "plane" || external.vals[last] != planeExternal {
		t.Fatalf("external row: cols %v vals %v", external.cols, external.vals)
	}
	if len(external.cols) != len(internal.cols)+1 {
		t.Fatalf("external row adds more than plane: %v", external.cols)
	}
}

// RM11: a tenant-sent plane never reaches the row.
func TestRegisterBodyPlaneIsIgnored(t *testing.T) {
	typ := reflect.TypeOf(RegisterDatabaseRequest{})
	for i := 0; i < typ.NumField(); i++ {
		if tag := strings.Split(typ.Field(i).Tag.Get("json"), ",")[0]; tag == "plane" {
			t.Fatalf("RegisterDatabaseRequest.%s accepts plane", typ.Field(i).Name)
		}
	}
	var req RegisterDatabaseRequest
	if err := json.Unmarshal([]byte(`{"engine":"postgresql","name":"n","connection_string":"postgresql://x","plane":"external"}`), &req); err != nil {
		t.Fatal(err)
	}
	row, err := buildMountRow(mountInsert{userID: "u", req: req})
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(strings.Join(row.cols, " "), "plane") {
		t.Fatalf("body plane reached the row: %v", row.cols)
	}
}

// RM11: PATCH of plane is a 4xx, alone or with another field.
func TestPatchPlaneIsRefused(t *testing.T) {
	t.Setenv("ADAPTER_REGISTRY_IDENTITY_HMAC", "")
	t.Setenv("SERVICE_TOKEN_MODE", "")
	t.Setenv("INTERNAL_SERVICE_TOKEN_PREV", "")
	for _, body := range []string{`{"plane":"internal"}`, `{"plane":"external","name":"x"}`} {
		rt := &routes{serviceToken: testToken, rotation: serviceauth.NewRotationNotice(nil, nil)}
		r := httptest.NewRequest(http.MethodPatch, "/databases/mount-1", strings.NewReader(body))
		r.Header.Set("X-Service-Token", testToken)
		r.Header.Set("X-Baas-User-Id", "user-1")
		w := httptest.NewRecorder()
		rt.patch(w, r)
		if msg := assertPatchError(t, w, http.StatusBadRequest, "validation_error"); msg != "plane is immutable" {
			t.Fatalf("%s: message = %q", body, msg)
		}
	}
}

func externalMux() *http.ServeMux {
	mux := http.NewServeMux()
	Mount(mux, nil, testToken, serviceauth.NewRotationNotice(nil, nil))
	return mux
}

// RM13: the route answers 404 with the flag off (never 405 via GET /databases/{id}).
func TestRegisterExternalRouteIs404WhenFlagOff(t *testing.T) {
	for _, value := range []string{"", "off", "1"} {
		t.Setenv("H6_EXTERNAL_PLANE", value)
		r := httptest.NewRequest(http.MethodPost, "/databases/external", strings.NewReader(`{}`))
		r.Header.Set("X-Service-Token", testToken)
		w := httptest.NewRecorder()
		externalMux().ServeHTTP(w, r)
		assertPatchError(t, w, http.StatusNotFound, "not_found")
	}
}

func TestRegisterExternalNeedsTheServiceToken(t *testing.T) {
	t.Setenv("H6_EXTERNAL_PLANE", "on")
	t.Setenv("ADAPTER_REGISTRY_IDENTITY_HMAC", "")
	r := httptest.NewRequest(http.MethodPost, "/databases/external", strings.NewReader(`{}`))
	r.Header.Set("X-Baas-User-Id", "user-1")
	w := httptest.NewRecorder()
	externalMux().ServeHTTP(w, r)
	assertPatchError(t, w, http.StatusUnauthorized, "unauthorized")
}

func TestRegisterExternalRefusesAnEngineBeforeTheService(t *testing.T) {
	t.Setenv("H6_EXTERNAL_PLANE", "on")
	t.Setenv("H6_EXTERNAL_MSSQL", "")
	t.Setenv("ADAPTER_REGISTRY_IDENTITY_HMAC", "")
	t.Setenv("SERVICE_TOKEN_MODE", "")
	t.Setenv("INTERNAL_SERVICE_TOKEN_PREV", "")
	body := `{"engine":"mongodb","name":"n","connection_string":"mongodb://u:` + canary + `@db.example.com/x"}`
	r := httptest.NewRequest(http.MethodPost, "/databases/external", strings.NewReader(body))
	r.Header.Set("X-Service-Token", testToken)
	r.Header.Set("X-Baas-User-Id", "user-1")
	w := httptest.NewRecorder()
	externalMux().ServeHTTP(w, r)
	assertPatchError(t, w, http.StatusBadRequest, "engine_not_allowed_external")
	if strings.Contains(w.Body.String(), canary) {
		t.Fatalf("body echoes the DSN: %s", w.Body.String())
	}
}

// RM13 defence in depth: the service refuses even if a caller skips the handler.
func TestRegisterExternalServiceRefusesWhenFlagOff(t *testing.T) {
	t.Setenv("H6_EXTERNAL_PLANE", "off")
	_, err := (&Service{}).RegisterExternal(t.Context(), "u", RegisterDatabaseRequest{Engine: "postgresql"})
	if !errors.Is(err, ErrExternalPlaneOff) {
		t.Fatalf("err = %v, want ErrExternalPlaneOff", err)
	}
}

func TestWriteRegisterErrorMapsExternalSentinels(t *testing.T) {
	for _, tc := range []struct {
		err    error
		status int
		code   string
	}{
		{ErrEngineNotAllowedExternal, http.StatusBadRequest, "engine_not_allowed_external"},
		{ErrDynamoStaticKeysRequired, http.StatusBadRequest, "dynamo_static_keys_required"},
		{ErrRedisTLSNotSupported, http.StatusBadRequest, "redis_tls_not_supported"},
		{ErrExternalPlaneOff, http.StatusNotFound, "not_found"},
	} {
		w := httptest.NewRecorder()
		writeRegisterError(w, RegisterDatabaseRequest{}, tc.err)
		assertPatchError(t, w, tc.status, tc.code)
	}
}

// RM16: an internal mount's /connect body has no plane key; an external one says so.
func TestConnectionResultPlaneOnlyForExternal(t *testing.T) {
	internal, _ := json.Marshal(withPlane(ConnectionResult{Engine: "postgresql"}, mountRow{plane: planeInternal}))
	if strings.Contains(string(internal), "plane") {
		t.Fatalf("internal /connect names plane: %s", internal)
	}
	external, _ := json.Marshal(withPlane(ConnectionResult{Engine: "postgresql"}, mountRow{plane: planeExternal}))
	if !strings.Contains(string(external), `"plane":"external"`) {
		t.Fatalf("external /connect lacks plane: %s", external)
	}
}

// RM14: RegisterExternal seals through the same sealCredential as plane 1
// (register.go), so a max-tier tenant still cannot store a plaintext DSN.
func TestMaxTierRefusesAPlaintextDsnBeforeSealing(t *testing.T) {
	req := RegisterDatabaseRequest{Engine: "postgresql", ConnectionString: "postgres://u:" + canary + "@db.example.com/x"}
	_, err := (&Service{}).sealCredential(t.Context(), req, true, packages.Package{SecurityMode: "max"})
	if !errors.Is(err, ErrPlaintextDsnForbidden) {
		t.Fatalf("err = %v, want ErrPlaintextDsnForbidden", err)
	}
}
