/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   handler.go                                         :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:38:33 by dlesieur          #+#    #+#             */
/*   Updated: 2026/06/21 04:38:34 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

package adapterregistry

import (
	"context"
	"encoding/json"
	"net/http"

	"github.com/dlesieur/mini-baas/control-plane/internal/httpx"
	"github.com/dlesieur/mini-baas/control-plane/internal/serviceauth"
)

const msgNotFound = "database not found"

// routes binds the service + service token for handler methods.
type routes struct {
	svc          *Service
	serviceToken string
	rotation     *serviceauth.RotationNotice
}

// Mount registers adapter-registry routes onto the shared mux.
//
// Identity model for the shadow phase: the trust boundary (Kong / gateway)
// injects the authenticated tenant as the `X-User-Id` header. The internal
// `/connect`, patch and delete routes additionally require the service token,
// mirroring the legacy ServiceTokenGuard / RolesGuard; the other routes go
// through the staged requireService gate (service_gate.go).
//
// DELETE /databases/{id}/self is the caller-scoped delete for the self-serve
// dynamic builder (BUILDER): unlike the admin DELETE /databases/{id} (which
// bypasses RLS for operator teardown), it binds `AND tenant_id = $caller` in
// the SQL, so a mount UUID is NEVER a bearer capability — a tenant can only
// delete its OWN mount. It is service-token gated like /connect (the trust
// boundary forwards the asserted tenant header).
//
// rotation (may be nil) signals requests still authenticated by the previous
// service token (INTERNAL_SERVICE_TOKEN_PREV) — see serviceauth.RotationNotice.
func Mount(mux *http.ServeMux, svc *Service, serviceToken string, rotation *serviceauth.RotationNotice) {
	rt := &routes{svc: svc, serviceToken: serviceToken, rotation: rotation}
	mux.HandleFunc("POST /databases", rt.register)
	mux.HandleFunc("POST /databases/external", rt.registerExternal)
	mux.HandleFunc("GET /databases", rt.list)
	mux.HandleFunc("GET /databases/{id}", rt.findOne)
	mux.HandleFunc("GET /databases/{id}/connect", rt.connect)
	mux.HandleFunc("GET /databases/{id}/descriptor", rt.descriptor)
	mux.HandleFunc("PATCH /databases/{id}", rt.patch)
	mux.HandleFunc("DELETE /databases/{id}", rt.remove)
	mux.HandleFunc("DELETE /databases/{id}/self", rt.removeScoped)
}

func (rt *routes) register(w http.ResponseWriter, r *http.Request) {
	if !rt.requireService(w, r) {
		return
	}
	rt.registerWith(w, r, rt.svc.Register)
}

// registerExternal is POST /databases/external, the only writer of
// plane='external' (H6). It stays mounted and answers 404 while
// H6_EXTERNAL_PLANE is off: unmounted, GET /databases/{id} would match the
// path and answer 405. It takes the strict service token, like connect.
func (rt *routes) registerExternal(w http.ResponseWriter, r *http.Request) {
	if !externalPlaneEnabled() {
		httpx.WriteError(w, http.StatusNotFound, "not_found", "not found")
		return
	}
	if !rt.validServiceToken(r) {
		httpx.WriteError(w, http.StatusUnauthorized, "unauthorized", "service token required")
		return
	}
	rt.registerWith(w, r, func(ctx context.Context, userID string, req RegisterDatabaseRequest) (RegisterResult, error) {
		return rt.svc.RegisterExternal(ctx, userID, req)
	})
}

type registerFunc func(ctx context.Context, userID string, req RegisterDatabaseRequest) (RegisterResult, error)

// registerWith runs the register steps after the service-token check: caller
// identity, body, validation, the store call, the error mapping.
func (rt *routes) registerWith(w http.ResponseWriter, r *http.Request, store registerFunc) {
	userID, ok := rt.requireUser(w, r)
	if !ok {
		return
	}
	var req RegisterDatabaseRequest
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
		httpx.WriteError(w, http.StatusBadRequest, "bad_request", "invalid JSON body")
		return
	}
	if err := req.Validate(); err != nil {
		httpx.WriteError(w, http.StatusBadRequest, "validation_error", err.Error())
		return
	}
	res, err := store(r.Context(), userID, req)
	if err != nil {
		writeRegisterError(w, req, err)
		return
	}
	httpx.WriteJSON(w, http.StatusCreated, res)
}

func (rt *routes) list(w http.ResponseWriter, r *http.Request) {
	if !rt.requireService(w, r) {
		return
	}
	userID, ok := rt.requireUser(w, r)
	if !ok {
		return
	}
	out, err := rt.svc.List(r.Context(), userID)
	if err != nil {
		writeInternalError(w, err)
		return
	}
	httpx.WriteJSON(w, http.StatusOK, out)
}

func (rt *routes) findOne(w http.ResponseWriter, r *http.Request) {
	if !rt.requireService(w, r) {
		return
	}
	userID, ok := rt.requireUser(w, r)
	if !ok {
		return
	}
	db, err := rt.svc.FindOne(r.Context(), userID, r.PathValue("id"))
	if rt.handleLookupError(w, err) {
		return
	}
	httpx.WriteJSON(w, http.StatusOK, db)
}

// descriptor serves the mount's credential-free location (G4) under the same user scope
// as findOne.
func (rt *routes) descriptor(w http.ResponseWriter, r *http.Request) {
	if !rt.requireService(w, r) {
		return
	}
	userID, ok := rt.requireUser(w, r)
	if !ok {
		return
	}
	d, err := rt.svc.Describe(r.Context(), userID, r.PathValue("id"))
	if rt.handleLookupError(w, err) {
		return
	}
	httpx.WriteJSON(w, http.StatusOK, d)
}

func (rt *routes) connect(w http.ResponseWriter, r *http.Request) {
	if !rt.validServiceToken(r) {
		httpx.WriteError(w, http.StatusUnauthorized, "unauthorized", "service token required")
		return
	}
	userID, ok := rt.requireUser(w, r)
	if !ok {
		return
	}
	conn, err := rt.svc.GetConnection(r.Context(), userID, r.PathValue("id"))
	if rt.handleLookupError(w, err) {
		return
	}
	httpx.WriteJSON(w, http.StatusOK, conn)
}
