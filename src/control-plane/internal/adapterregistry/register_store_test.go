package adapterregistry

import (
	"strings"
	"testing"
)

// TestBuildMountRowColumns pins the column layout of each credential mode to
// the three hand-written INSERTs it replaced, value for value.
func TestBuildMountRowColumns(t *testing.T) {
	req := RegisterDatabaseRequest{
		Engine: "postgresql", Name: "n", ReadScoped: true,
		CredentialRef: CredentialRefInput{Provider: "vault", Reference: "kv/x"},
	}
	payload := EncryptedPayload{Encrypted: []byte{1}, IV: []byte{2}, Tag: []byte{3}, Salt: []byte{4}}
	cases := []struct {
		name string
		plan mountPlan
		cols string
	}{
		{
			"cred-ref",
			mountPlan{usingRef: true},
			"tenant_id engine name cred_provider cred_reference cred_version isolation shared_resources read_scoped",
		},
		{
			"cmek",
			mountPlan{usingCMEK: true, payload: payload, cmekWrap: []byte{5}, cmekKeyID: "k"},
			"tenant_id engine name connection_enc connection_iv connection_tag cmek_wrapped_dek cmek_kms_key_id isolation shared_resources read_scoped",
		},
		{
			"inline",
			mountPlan{payload: payload},
			"tenant_id engine name connection_enc connection_iv connection_tag connection_salt isolation shared_resources read_scoped",
		},
	}
	for _, tc := range cases {
		row, err := buildMountRow(mountInsert{userID: "u", req: req, isolation: "shared_rls", p: tc.plan})
		if err != nil {
			t.Fatalf("%s: %v", tc.name, err)
		}
		if got := strings.Join(row.cols, " "); got != tc.cols {
			t.Fatalf("%s: cols\n got %s\nwant %s", tc.name, got, tc.cols)
		}
		if len(row.vals) != len(row.cols) {
			t.Fatalf("%s: %d values for %d columns", tc.name, len(row.vals), len(row.cols))
		}
		if row.vals[0] != "u" || row.vals[len(row.vals)-1] != true {
			t.Fatalf("%s: values out of order: %v", tc.name, row.vals)
		}
	}
}

func TestMountRowSQL(t *testing.T) {
	row := insertRow{}
	row.set("tenant_id", "u")
	row.set("engine", "redis")
	want := "INSERT INTO public.tenant_databases (tenant_id, engine) VALUES ($1, $2) " +
		"RETURNING id, engine, name, created_at::text"
	if got := row.sql(); got != want {
		t.Fatalf("sql\n got %s\nwant %s", got, want)
	}
}

// A cred-ref mount with no version stores NULL, as insertCredRef did.
func TestBuildMountRowEmptyVersionIsNull(t *testing.T) {
	req := RegisterDatabaseRequest{CredentialRef: CredentialRefInput{Provider: "vault", Reference: "kv/x"}}
	row, err := buildMountRow(mountInsert{req: req, p: mountPlan{usingRef: true}})
	if err != nil {
		t.Fatal(err)
	}
	if row.vals[5] != nil {
		t.Fatalf("cred_version = %v, want nil", row.vals[5])
	}
}
