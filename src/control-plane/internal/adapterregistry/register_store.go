/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   register_store.go                                  :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:38:52 by dlesieur          #+#    #+#             */
/*   Updated: 2026/06/21 04:38:53 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

package adapterregistry

import (
	"context"
	"encoding/json"
	"errors"
	"strconv"
	"strings"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgconn"
)

// mountInsert is the row being inserted: the tx, the owning tenant, the request,
// the resolved isolation, the sealed credential plan, and the result sink.
type mountInsert struct {
	tx        pgx.Tx
	userID    string
	req       RegisterDatabaseRequest
	isolation string
	plane     string
	p         mountPlan
	out       *RegisterResult
}

// insertMount writes the row in the column layout the credential mode dictates
// (cred-ref / CMEK-envelope / inline-master-key) and scans the result into out.
func insertMount(ctx context.Context, m mountInsert) error {
	row, err := buildMountRow(m)
	if err != nil {
		return err
	}
	return m.tx.QueryRow(ctx, row.sql(), row.vals...).
		Scan(&m.out.ID, &m.out.Engine, &m.out.Name, &m.out.CreatedAt)
}

// sharedResourcesValue marshals the request's optional shared-table list to a
// JSONB value for INSERT, or nil (SQL NULL) when none is set — so a mount
// registered without shared_resources stores NULL = byte-parity with today.
func sharedResourcesValue(names []string) (any, error) {
	if len(names) == 0 {
		return nil, nil
	}
	b, err := json.Marshal(names)
	if err != nil {
		return nil, err
	}
	return b, nil
}

// insertRow is one INSERT into tenant_databases: column names and their
// values, in order.
type insertRow struct {
	cols []string
	vals []any
}

func (r *insertRow) set(col string, val any) {
	r.cols = append(r.cols, col)
	r.vals = append(r.vals, val)
}

func (r insertRow) sql() string {
	marks := make([]string, len(r.cols))
	for i := range marks {
		marks[i] = "$" + strconv.Itoa(i+1)
	}
	return "INSERT INTO public.tenant_databases (" + strings.Join(r.cols, ", ") +
		") VALUES (" + strings.Join(marks, ", ") + ") RETURNING id, engine, name, created_at::text"
}

// buildMountRow lays out the row per credential mode. cred-ref: NULL inline
// columns, cred_* set, an empty version stored NULL (the data plane reads it as
// latest). CMEK: DEK-encrypted DSN in enc/iv/tag with NO salt (no KDF) plus the
// wrapped DEK and KMS key id; the 3-way check of migration 061 / EnsureSchema
// enforces that shape. Inline: enc/iv/tag/salt under the master key.
func buildMountRow(m mountInsert) (insertRow, error) {
	shared, err := sharedResourcesValue(m.req.SharedResources)
	if err != nil {
		return insertRow{}, err
	}
	var row insertRow
	row.set("tenant_id", m.userID)
	row.set("engine", m.req.Engine)
	row.set("name", m.req.Name)
	switch {
	case m.p.usingRef:
		var version any
		if m.req.CredentialRef.Version != "" {
			version = m.req.CredentialRef.Version
		}
		row.set("cred_provider", m.req.CredentialRef.Provider)
		row.set("cred_reference", m.req.CredentialRef.Reference)
		row.set("cred_version", version)
	case m.p.usingCMEK:
		row.set("connection_enc", m.p.payload.Encrypted)
		row.set("connection_iv", m.p.payload.IV)
		row.set("connection_tag", m.p.payload.Tag)
		row.set("cmek_wrapped_dek", m.p.cmekWrap)
		row.set("cmek_kms_key_id", m.p.cmekKeyID)
	default:
		row.set("connection_enc", m.p.payload.Encrypted)
		row.set("connection_iv", m.p.payload.IV)
		row.set("connection_tag", m.p.payload.Tag)
		row.set("connection_salt", m.p.payload.Salt)
	}
	row.set("isolation", m.isolation)
	row.set("shared_resources", shared)
	row.set("read_scoped", m.req.ReadScoped)
	if m.plane == planeExternal {
		row.set("plane", planeExternal)
	}
	return row, nil
}

// mapRegisterError translates a tx error into the package's sentinel set: the
// quota sentinel passes through, a 23505 unique violation becomes ErrConflict,
// nil stays nil. Byte-identical to the inline error handling it replaced.
func mapRegisterError(err error) error {
	if err == nil || errors.Is(err, ErrMountQuotaExceeded) {
		return err
	}
	var pgErr *pgconn.PgError
	if errors.As(err, &pgErr) && pgErr.Code == "23505" {
		return ErrConflict
	}
	return err
}
