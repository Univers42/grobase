/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   handler_delete.go                                  :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:38:30 by dlesieur          #+#    #+#             */
/*   Updated: 2026/06/21 04:38:32 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

package adapterregistry

import (
	"errors"
	"log/slog"
	"net/http"

	"github.com/dlesieur/mini-baas/control-plane/internal/httpx"
)

func (rt *routes) remove(w http.ResponseWriter, r *http.Request) {
	if !rt.validServiceToken(r) {
		httpx.WriteError(w, http.StatusUnauthorized, "unauthorized", "service token required")
		return
	}
	if rt.handleLookupError(w, rt.svc.Remove(r.Context(), r.PathValue("id"))) {
		return
	}
	httpx.WriteJSON(w, http.StatusOK, map[string]bool{"deleted": true})
}

// removeScoped is the CALLER-SCOPED delete for the self-serve builder. It
// requires the service token (the internal trust boundary) AND resolves the
// caller tenant from the asserted identity header, then deletes ONLY a mount
// owned by that caller (the service binds `AND tenant_id = $caller`). A mount
// UUID is therefore not a bearer capability across tenants.
func (rt *routes) removeScoped(w http.ResponseWriter, r *http.Request) {
	if !rt.validServiceToken(r) {
		httpx.WriteError(w, http.StatusUnauthorized, "unauthorized", "service token required")
		return
	}
	userID, ok := rt.requireUser(w, r)
	if !ok {
		return
	}
	if rt.handleLookupError(w, rt.svc.RemoveScoped(r.Context(), userID, r.PathValue("id"))) {
		return
	}
	httpx.WriteJSON(w, http.StatusOK, map[string]bool{"deleted": true})
}

// handleLookupError writes the response for not-found / internal errors and
// reports whether the caller should stop. Returns false on success (err == nil).
func (rt *routes) handleLookupError(w http.ResponseWriter, err error) bool {
	switch {
	case err == nil:
		return false
	case errors.Is(err, ErrNotFound):
		httpx.WriteError(w, http.StatusNotFound, "not_found", msgNotFound)
	default:
		writeInternalError(w, err)
	}
	return true
}

// writeRegisterError maps a Register error to its HTTP response. Conflict → 409;
// the S2 plaintext-DSN denial and the Phase 4 engine/quota denials → 403; any
// other error → 500. Byte-identical to the inline switch it replaced.
func writeRegisterError(w http.ResponseWriter, req RegisterDatabaseRequest, err error) {
	switch {
	case errors.Is(err, ErrConflict):
		httpx.WriteError(w, http.StatusConflict, "conflict", "database \""+req.Name+"\" already registered")
	case errors.Is(err, ErrPlaintextDsnForbidden):
		httpx.WriteError(w, http.StatusForbidden, "plaintext_dsn_forbidden", err.Error())
	case errors.Is(err, ErrEngineNotInPackage):
		httpx.WriteError(w, http.StatusForbidden, "engine_not_in_package", err.Error())
	case errors.Is(err, ErrMountQuotaExceeded):
		httpx.WriteError(w, http.StatusForbidden, "mount_quota_exceeded", err.Error())
	case errors.Is(err, ErrExternalPlaneOff):
		httpx.WriteError(w, http.StatusNotFound, "not_found", "not found")
	case errors.Is(err, ErrEngineNotAllowedExternal):
		httpx.WriteError(w, http.StatusBadRequest, "engine_not_allowed_external", err.Error())
	case errors.Is(err, ErrDynamoStaticKeysRequired):
		httpx.WriteError(w, http.StatusBadRequest, "dynamo_static_keys_required", err.Error())
	case errors.Is(err, ErrRedisTLSNotSupported):
		httpx.WriteError(w, http.StatusBadRequest, "redis_tls_not_supported", err.Error())
	default:
		writeInternalError(w, err)
	}
}

// writeInternalError answers 500 with a fixed message. A driver error can quote the
// DSN it dialled, so the client never sees it and the log sees it DSN-redacted (m230).
func writeInternalError(w http.ResponseWriter, err error) {
	slog.Default().Error("adapter registry internal error", "error", httpx.RedactDSN(err.Error()))
	httpx.WriteError(w, http.StatusInternalServerError, "internal_error", "internal server error")
}

// validServiceToken reports whether the request carries a valid service token.
// It delegates to serviceauth.RotationNotice.Accept (constant-time compare, see
// serviceauth.SecureCompare), which also signals a previous-token acceptance.
func (rt *routes) validServiceToken(r *http.Request) bool {
	return rt.rotation.Accept(r, rt.serviceToken)
}
