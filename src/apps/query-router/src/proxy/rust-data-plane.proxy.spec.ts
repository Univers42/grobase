// `@jest/globals` (bundled with jest) provides the typings — the monorepo does
// not ship `@types/jest`, so the globals must be imported explicitly.
import { afterEach, describe, expect, it } from '@jest/globals';
import { ConfigService } from '@nestjs/config';
import { HttpService } from '@nestjs/axios';
import {
  BadGatewayException,
  ForbiddenException,
  InternalServerErrorException,
  ServiceUnavailableException,
} from '@nestjs/common';
import { of, throwError } from 'rxjs';
import { computeServiceAuth } from '@mini-baas/common';
import {
  assertOriginOnly,
  RustDataPlaneProxy,
  type RustProxyContext,
} from './rust-data-plane.proxy';

// The constructor only reads config (it never touches HttpService), so a config
// double + an empty http double fully exercises the URL/flag/engine resolution.
function make(env: Record<string, string> = {}, http: unknown = {}): RustDataPlaneProxy {
  const config = {
    get: (key: string, def?: unknown) => env[key] ?? def,
  } as unknown as ConfigService;
  return new RustDataPlaneProxy(config, http as HttpService);
}

describe('RustDataPlaneProxy constructor', () => {
  it('builds with the default in-cluster data-plane URL (forwarding off)', () => {
    expect(make()).toBeDefined();
  });

  it('honours RUST_DATA_PLANE_FORWARD + a custom engine allowlist from config', () => {
    expect(
      make({
        RUST_DATA_PLANE_FORWARD: 'true',
        RUST_DATA_PLANE_FORWARD_ENGINES: 'postgresql, mysql ,',
        RUST_DATA_PLANE_URL: 'https://dp:9999',
      }),
    ).toBeDefined();
  });
});

describe('RUST_DATA_PLANE_URL is an origin', () => {
  it('accepts scheme://host:port with or without the trailing slash', () => {
    expect(() => assertOriginOnly('http://data-plane-router-rust:4011')).not.toThrow();
    expect(() => assertOriginOnly('https://dp:9999/')).not.toThrow();
  });

  it('refuses a path or a query, which would break every signed call', () => {
    expect(() => assertOriginOnly('http://dp:4011/prefix')).toThrow(/must be an origin/);
    expect(() => assertOriginOnly('http://dp:4011/?x=1')).toThrow(/must be an origin/);
    expect(() => make({ RUST_DATA_PLANE_URL: 'http://dp:4011/api' })).toThrow(/must be an origin/);
  });
});

describe('postJson signs the bytes it sends', () => {
  const saved = process.env.SERVICE_TOKEN_MODE;
  afterEach(() => {
    if (saved === undefined) delete process.env.SERVICE_TOKEN_MODE;
    else process.env.SERVICE_TOKEN_MODE = saved;
  });

  type Sent = { url: string; body: unknown; headers: Record<string, string> };
  function capture(): { http: unknown; sent: Sent[] } {
    const sent: Sent[] = [];
    const http = {
      post: (url: string, body: unknown, opts: { headers: Record<string, string> }) => {
        sent.push({ url, body, headers: opts.headers });
        return of({ data: { rows: [], affected_rows: 0 } });
      },
    };
    return { http, sent };
  }
  const context: RustProxyContext = {
    databaseId: 'db1',
    engine: 'postgresql',
    tenantId: 't1',
    userId: 'u1',
    credentialReference: 'ref',
    credentialVersion: '1',
    connectionString: 'postgres://example/db',
  };

  it('in hmac mode: a string body, JSON content type, and a v1 signature over that string', async () => {
    process.env.SERVICE_TOKEN_MODE = 'hmac';
    const { http, sent } = capture();
    const proxy = make({ ADAPTER_REGISTRY_SERVICE_TOKEN: 'test-token' }, http);
    await proxy.execute(context, 'notes', 'list', {} as never);

    const [{ url, body, headers }] = sent;
    expect(url).toBe('http://data-plane-router-rust:4011/v1/query');
    expect(typeof body).toBe('string');
    expect(headers['Content-Type']).toBe('application/json');
    expect(headers['X-Service-Token']).toBeUndefined();
    // computeServiceAuth matches the Rust golden vectors byte for byte
    // (service-auth.spec.ts), so equality here means the Rust verifier accepts it.
    const ts = Number(headers['X-Service-Auth'].split('.')[1]);
    expect(headers['X-Service-Auth']).toBe(
      computeServiceAuth('test-token', 'POST', '/v1/query', body as string, ts),
    );
  });

  it('signs with DATA_PLANE_KEY_QUERY_ROUTER when set, not the shared token', async () => {
    process.env.SERVICE_TOKEN_MODE = 'hmac';
    const { http, sent } = capture();
    const env = { ADAPTER_REGISTRY_SERVICE_TOKEN: 'shared', DATA_PLANE_KEY_QUERY_ROUTER: 'qr-key' };
    await make(env, http).execute(context, 'notes', 'list', {} as never);

    const [{ body, headers }] = sent;
    const ts = Number(headers['X-Service-Auth'].split('.')[1]);
    expect(headers['X-Service-Auth']).toBe(
      computeServiceAuth('qr-key', 'POST', '/v1/query', body as string, ts),
    );
  });

  it('outside hmac mode: the static token, as before', async () => {
    delete process.env.SERVICE_TOKEN_MODE;
    const { http, sent } = capture();
    await make({ ADAPTER_REGISTRY_SERVICE_TOKEN: 'tok' }, http).execute(
      context,
      'notes',
      'list',
      {} as never,
    );
    expect(sent[0].headers['X-Service-Token']).toBe('tok');
    expect(sent[0].headers['X-Service-Auth']).toBeUndefined();
  });

  it('commit and rollback carry the caller identity for the tenant check', async () => {
    const { http, sent } = capture();
    const proxy = make({}, http);
    await proxy.commitTransaction(context, 'tx/1');
    await proxy.rollbackTransaction(context, 'tx/2');

    expect(sent.map((s) => s.url)).toEqual([
      'http://data-plane-router-rust:4011/v1/transactions/tx%2F1/commit',
      'http://data-plane-router-rust:4011/v1/transactions/tx%2F2/rollback',
    ]);
    for (const { body } of sent) {
      expect(JSON.parse(body as string).identity).toMatchObject({
        tenant_id: 't1',
        user_id: 'u1',
      });
    }
  });

  it('with no token configured: no auth header at all', async () => {
    process.env.SERVICE_TOKEN_MODE = 'hmac';
    const { http, sent } = capture();
    await make({}, http).execute(context, 'notes', 'list', {} as never);
    expect(Object.keys(sent[0].headers)).toEqual(['Content-Type']);
  });
});

// H6 RM12/RM13: an external row goes to plane 2 or nowhere — never plane 1.
describe('upstream selection by plane', () => {
  const saved = { mode: process.env.SERVICE_TOKEN_MODE };
  afterEach(() => {
    if (saved.mode === undefined) delete process.env.SERVICE_TOKEN_MODE;
    else process.env.SERVICE_TOKEN_MODE = saved.mode;
  });

  type Sent = { url: string; body: unknown; headers: Record<string, string> };
  function capture(fail = false): { http: unknown; sent: Sent[] } {
    const sent: Sent[] = [];
    const http = {
      post: (url: string, body: unknown, opts: { headers: Record<string, string> }) => {
        sent.push({ url, body, headers: opts.headers });
        if (fail) return throwError(() => new Error('connect ECONNREFUSED'));
        return of({ data: { rows: [], affected_rows: 0 } });
      },
    };
    return { http, sent };
  }
  const base: RustProxyContext = {
    databaseId: 'db1',
    engine: 'postgresql',
    tenantId: 't1',
    userId: 'u1',
    credentialReference: 'ref',
    credentialVersion: '1',
    connectionString: 'postgres://example/db',
  };
  const external = { ...base, plane: 'external' };
  const on = {
    H6_EXTERNAL_PLANE: 'on',
    DATA_PLANE_EXTERNAL_URL: 'http://data-plane-external:4011',
    DATA_PLANE_KEY_QUERY_ROUTER: 'p1-key',
    DATA_PLANE_EXTERNAL_KEY_QUERY_ROUTER: 'p2-key',
  };
  const run = (env: Record<string, string>, ctx: RustProxyContext, fail = false) => {
    const { http, sent } = capture(fail);
    return { sent, done: make(env, http).execute(ctx, 'notes', 'list', {} as never) };
  };

  it('an internal or plane-less row stays on plane 1 with the plane-1 key', async () => {
    process.env.SERVICE_TOKEN_MODE = 'hmac';
    for (const ctx of [base, { ...base, plane: 'internal' }]) {
      const { sent, done } = run(on, ctx);
      await done;
      const ts = Number(sent[0].headers['X-Service-Auth'].split('.')[1]);
      expect(sent[0].url).toBe('http://data-plane-router-rust:4011/v1/query');
      expect(sent[0].headers['X-Service-Auth']).toBe(
        computeServiceAuth('p1-key', 'POST', '/v1/query', sent[0].body as string, ts),
      );
    }
  });

  it('an external row goes to plane 2, signed with the plane-2 key', async () => {
    process.env.SERVICE_TOKEN_MODE = 'hmac';
    const { sent, done } = run(on, external);
    await done;
    const ts = Number(sent[0].headers['X-Service-Auth'].split('.')[1]);
    expect(sent[0].url).toBe('http://data-plane-external:4011/v1/query');
    expect(sent[0].headers['X-Service-Auth']).toBe(
      computeServiceAuth('p2-key', 'POST', '/v1/query', sent[0].body as string, ts),
    );
  });

  it('never signs a plane-2 call with the plane-1 key', async () => {
    process.env.SERVICE_TOKEN_MODE = 'hmac';
    const env: Record<string, string> = { ...on };
    delete env.DATA_PLANE_EXTERNAL_KEY_QUERY_ROUTER;
    const { sent, done } = run(env, external);
    await done;
    expect(sent[0].headers['X-Service-Auth']).toBeUndefined();
    expect(sent[0].headers['X-Service-Token']).toBeUndefined();
  });

  it('flag off (anything but exactly "on"): 403 and nothing is sent', async () => {
    for (const flag of [undefined, 'off', 'ON', '1', 'true']) {
      const env: Record<string, string> = { ...on };
      if (flag === undefined) delete env.H6_EXTERNAL_PLANE;
      else env.H6_EXTERNAL_PLANE = flag;
      const { sent, done } = run(env, external);
      await expect(done).rejects.toBeInstanceOf(ForbiddenException);
      expect(sent).toHaveLength(0);
    }
  });

  it('flag on but no plane-2 URL: 503, and no fallback to plane 1', async () => {
    const env: Record<string, string> = { ...on };
    delete env.DATA_PLANE_EXTERNAL_URL;
    const { sent, done } = run(env, external);
    await expect(done).rejects.toBeInstanceOf(ServiceUnavailableException);
    expect(sent).toHaveLength(0);
  });

  it('an unknown plane: 500 and nothing is sent', async () => {
    for (const plane of ['', 'External', 'plane3']) {
      const { sent, done } = run(on, { ...base, plane });
      await expect(done).rejects.toBeInstanceOf(InternalServerErrorException);
      expect(sent).toHaveLength(0);
    }
  });

  it('plane 2 unreachable: 502 after one plane-2 attempt, never a plane-1 retry', async () => {
    const { sent, done } = run(on, external, true);
    await expect(done).rejects.toBeInstanceOf(BadGatewayException);
    expect(sent.map((s) => s.url)).toEqual(['http://data-plane-external:4011/v1/query']);
  });

  it('a refused probe keeps its status instead of collapsing to 502', async () => {
    const { http, sent } = capture();
    const done = make({ ...on, H6_EXTERNAL_PLANE: 'off' }, http).probe(external);
    await expect(done).rejects.toBeInstanceOf(ForbiddenException);
    expect(sent).toHaveLength(0);
  });

  it('an external row is always forwarded, even with forwarding off for its engine', () => {
    const proxy = make({ RUST_DATA_PLANE_FORWARD: '0' });
    expect(proxy.shouldForward('postgresql')).toBe(false);
    expect(proxy.shouldForward('postgresql', 'external')).toBe(true);
    expect(proxy.shouldForward('mysql', 'external')).toBe(true);
  });

  it('refuses a plane-2 URL that is not an origin', () => {
    expect(() => make({ DATA_PLANE_EXTERNAL_URL: 'http://dp2:4011/x' })).toThrow(
      /must be an origin/,
    );
  });
});
