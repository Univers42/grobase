/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   writer.rs                                          :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:30:15 by dlesieur          #+#    #+#             */
/*   Updated: 2026/06/21 04:30:16 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! Single-writer GROUP COMMIT machinery.
//!
//! One OS thread owns one write connection per mount. Queued jobs execute in
//! groups of up to [`GROUP_MAX`] inside ONE transaction — a SAVEPOINT per job
//! keeps per-job atomicity (a failing job rolls back only itself) — so the
//! per-commit cost (and the WAL-checkpoint share) is amortized across the
//! group. Replies are sent only AFTER the group commits: an acked write is a
//! committed write.

use data_plane_core::{BatchSummary, DataPlaneError, DataPlaneResult, DataResult};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OpenFlags};

use super::exec::{exec_write, run_plan};
use super::harden::{harden, tune};
use super::journal;
use super::query::SqlPlan;

mod batch;
use batch::run_batch_in_savepoint;

/// Upper bound on jobs coalesced into one transaction. Big enough to amortize
/// the commit under load, small enough to bound reply latency for the first
/// job in a group.
const GROUP_MAX: usize = 128;

pub(super) enum WriteJob {
    /// One built CRUD statement (insert/update/delete/upsert).
    Plan(
        SqlPlan,
        tokio::sync::oneshot::Sender<DataPlaneResult<DataResult>>,
    ),
    /// An atomic multi-statement batch (its own savepoint = all-or-nothing).
    Batch(
        Vec<(SqlPlan, String)>,
        tokio::sync::oneshot::Sender<DataPlaneResult<BatchSummary>>,
    ),
    /// Raw write/DDL SQL (`expect_rows=false` shape).
    Raw {
        sql: String,
        params: Vec<SqlValue>,
        reply: tokio::sync::oneshot::Sender<DataPlaneResult<DataResult>>,
    },
    /// A structured-DDL statement (classified errors).
    Ddl(
        String,
        tokio::sync::oneshot::Sender<DataPlaneResult<DataResult>>,
    ),
}

/// A processed job's deferred outcome: replies fire after COMMIT.
enum Deferred {
    Data(
        tokio::sync::oneshot::Sender<DataPlaneResult<DataResult>>,
        DataPlaneResult<DataResult>,
    ),
    Batch(
        tokio::sync::oneshot::Sender<DataPlaneResult<BatchSummary>>,
        DataPlaneResult<BatchSummary>,
    ),
}

impl Deferred {
    fn send(self, commit: Option<&rusqlite::Error>, preserve: bool) {
        fn gate<T>(
            commit: Option<&rusqlite::Error>,
            preserve: bool,
            result: DataPlaneResult<T>,
        ) -> DataPlaneResult<T> {
            match (commit, result) {
                (Some(err), Ok(_)) if preserve => Err(journal::failure("commit", err)),
                (Some(_), Ok(_)) => Err(DataPlaneError::Backend {
                    message: "sqlite group commit failed".into(),
                }),
                (_, result) => result,
            }
        }
        match self {
            Self::Data(tx, r) => {
                let _ = tx.send(gate(commit, preserve, r));
            }
            Self::Batch(tx, r) => {
                let _ = tx.send(gate(commit, preserve, r));
            }
        }
    }
}

pub(super) fn open_writer_conn(
    path: &str,
    flags: OpenFlags,
) -> Result<Connection, rusqlite::Error> {
    let mut conn = Connection::open_with_flags(path, flags)?;
    tune(&conn, journal::preserved(flags))?;
    harden(&mut conn)?;
    Ok(conn)
}

pub(super) fn writer_loop(
    path: &str,
    flags: OpenFlags,
    mut jobs: tokio::sync::mpsc::UnboundedReceiver<WriteJob>,
) {
    let preserve = journal::preserved(flags);
    let mut identity = None;
    let mut opened = (!preserve).then(|| open_writer_conn(path, flags));
    while let Some(first) = jobs.blocking_recv() {
        let mut group = vec![first];
        while group.len() < GROUP_MAX {
            let Ok(job) = jobs.try_recv() else { break };
            group.push(job);
        }
        let current = match preserve.then(|| journal::check(path, true)).transpose() {
            Ok(current) => current,
            Err(err) => {
                reject_group(group, || journal::access_error(&err));
                continue;
            }
        };
        if identity != current {
            opened = None;
            identity = current;
        }
        let reopen = match opened.get_or_insert_with(|| open_writer_conn(path, flags)) {
            Ok(conn) => run_group(conn, group, preserve),
            Err(err) => {
                reject_group(group, || failed("writer connection", err, preserve));
                preserve
            }
        };
        if reopen {
            opened = None;
        }
    }
}

fn failed(stage: &str, err: &rusqlite::Error, preserve: bool) -> DataPlaneError {
    if preserve {
        journal::failure(stage, err)
    } else {
        DataPlaneError::Backend {
            message: format!("sqlite {stage} failed: {err}"),
        }
    }
}

fn reject_group(group: Vec<WriteJob>, error: impl Fn() -> DataPlaneError) {
    for job in group {
        match job {
            WriteJob::Plan(_, tx) | WriteJob::Raw { reply: tx, .. } | WriteJob::Ddl(_, tx) => {
                let _ = tx.send(Err(error()));
            }
            WriteJob::Batch(_, tx) => {
                let _ = tx.send(Err(error()));
            }
        }
    }
}

fn run_group(conn: &Connection, group: Vec<WriteJob>, preserve: bool) -> bool {
    let mut errors = journal::GroupErrors {
        preserve,
        reopen: false,
    };
    if let Err(err) = conn.execute_batch("BEGIN IMMEDIATE") {
        reject_group(group, || failed("begin", &err, preserve));
        return errors.record(&err);
    }
    let mut deferred = Vec::with_capacity(group.len());
    for (idx, job) in group.into_iter().enumerate() {
        deferred.push(process_in_savepoint(conn, idx, job, &mut errors));
    }
    let commit = conn.execute_batch("COMMIT").err();
    if let Some(err) = &commit {
        errors.record(err);
    }
    if commit.is_some() && !conn.is_autocommit() {
        if let Err(err) = conn.execute_batch("ROLLBACK") {
            errors.record(&err);
            tracing::error!("sqlite rollback failed: {err}; reopen the writer");
        }
    }
    for outcome in deferred {
        outcome.send(commit.as_ref(), preserve);
    }
    errors.reopen
}

/// Run one job inside its own savepoint: a failing job rolls back ONLY itself;
/// the surrounding group transaction (and its siblings) proceed.
fn process_in_savepoint(
    conn: &Connection,
    idx: usize,
    job: WriteJob,
    errors: &mut journal::GroupErrors,
) -> Deferred {
    let sp = format!("g{idx}");
    if let Err(e) = conn.execute_batch(&format!("SAVEPOINT {sp}")) {
        errors.record(&e);
        let err = DataPlaneError::Backend {
            message: format!("sqlite savepoint: {e}"),
        };
        return match job {
            WriteJob::Plan(_, tx) | WriteJob::Raw { reply: tx, .. } | WriteJob::Ddl(_, tx) => {
                Deferred::Data(tx, Err(err))
            }
            WriteJob::Batch(_, tx) => Deferred::Batch(tx, Err(err)),
        };
    }
    let (outcome, failed) = execute_job(conn, job, errors);
    if failed {
        finish_savepoint(conn, &format!("ROLLBACK TO {sp}"), errors);
    }
    finish_savepoint(conn, &format!("RELEASE {sp}"), errors);
    outcome
}

fn finish_savepoint(conn: &Connection, sql: &str, errors: &mut journal::GroupErrors) {
    if let Err(err) = conn.execute_batch(sql) {
        errors.record(&err);
        tracing::error!("sqlite {sql} failed: {err}");
    }
}

fn execute_job(
    conn: &Connection,
    job: WriteJob,
    errors: &mut journal::GroupErrors,
) -> (Deferred, bool) {
    match job {
        WriteJob::Plan(plan, tx) => {
            let r = super::window::guard_write(conn, &plan.guard)
                .and_then(|()| run_plan(conn, &plan).map_err(|err| errors.statement(err)));
            let failed = r.is_err();
            (Deferred::Data(tx, r), failed)
        }
        WriteJob::Raw { sql, params, reply } => {
            let r = exec_write(conn, &sql, &params)
                .map_err(|err| errors.statement(err))
                .map(|affected| DataResult::new(vec![], affected));
            let failed = r.is_err();
            (Deferred::Data(reply, r), failed)
        }
        WriteJob::Ddl(sql, tx) => {
            let r = conn
                .execute(&sql, [])
                .map(|_| DataResult::new(vec![], 0))
                .map_err(|err| errors.ddl(err));
            let failed = r.is_err();
            (Deferred::Data(tx, r), failed)
        }
        WriteJob::Batch(plans, tx) => {
            let r = run_batch_in_savepoint(conn, &plans, errors);
            let failed = r.is_err();
            (Deferred::Batch(tx, r), failed)
        }
    }
}

#[cfg(test)]
mod tests;
