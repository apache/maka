/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use std::num::NonZeroU64;
use std::path::PathBuf;

use clap::{Parser, Subcommand};

mod atif;
mod batch;
mod discovery;
mod guest;
mod harbor;

use crate::harbor::{HarborRunCliOptions, HarborRunOptions, run_trial, validate_subject};

#[derive(Parser)]
#[command(name = "maka-eval", about = "Minimal Maka Host evaluation runner")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run a Harbor task with native Maka Host inside Docker.
    Run(Box<HarborRunCliOptions>),
    /// Run a concurrent matrix of Harbor tasks and subjects with resume/reporting.
    Batch(Box<batch::BatchCliOptions>),
    /// Run the proactive-discovery evaluation against an isolated local Host.
    Discovery(Box<discovery::DiscoveryCliOptions>),
    /// Container-side entry executed inside Harbor Docker environments.
    #[command(hide = true)]
    GuestRun {
        #[arg(long)]
        request_file: PathBuf,
        #[arg(long)]
        result_file: PathBuf,
        #[arg(long)]
        timeout_ms: Option<NonZeroU64>,
    },
}

fn main() {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Run(opts) => run_command(*opts),
        Command::Batch(opts) => batch::run_batch(*opts),
        Command::Discovery(opts) => tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("failed to build tokio runtime: {e}"))
            .and_then(|rt| rt.block_on(discovery::run(*opts))),
        Command::GuestRun {
            request_file,
            result_file,
            timeout_ms,
        } => tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("failed to build tokio runtime: {e}"))
            .and_then(|rt| {
                rt.block_on(guest::run_from_files(
                    &request_file,
                    &result_file,
                    timeout_ms,
                ))
            }),
    };

    if let Err(err) = result {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn run_command(cli_opts: HarborRunCliOptions) -> Result<(), String> {
    let mut subject = harbor::SubjectConfig::Maka(cli_opts.subject);
    validate_subject(&mut subject)?;
    let outcome = run_trial(
        HarborRunOptions {
            task_path: &cli_opts.task_path,
            out_dir: &cli_opts.out_dir,
            harbor_bin: &cli_opts.harbor_bin,
            force_build: cli_opts.force_build,
            subject: &subject,
            verifier_env: &cli_opts.verifier_env,
        },
        None,
        false,
    )?;
    let (summary, validation) = outcome.settle();
    let summary_path = cli_opts.out_dir.join("run-summary.json");
    let encoded = serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())?;
    std::fs::write(&summary_path, format!("{encoded}\n"))
        .map_err(|e| format!("failed to write {}: {e}", summary_path.display()))?;
    println!("{encoded}");

    validation
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_modes_conflict_with_single_subject_flags() {
        for (mode, arg) in [
            ("--resume", "--provider=deepseek"),
            ("--retry-infra", "--max-steps=1"),
            (
                "--subjects-file=subjects.json",
                "--sandbox-mode=danger-full-access",
            ),
        ] {
            let error = Cli::try_parse_from(["maka-eval", "batch", "--out=out", mode, arg])
                .err()
                .expect(arg);
            assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
            assert!(error.to_string().contains(arg.split_once('=').unwrap().0));
        }
    }
}
