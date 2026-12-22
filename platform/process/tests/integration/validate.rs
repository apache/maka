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

//! The shell command validator's rejection message is the only contract
//! surface callers see when a request is refused; it must state the policy
//! the validator actually enforces.

use maka_agent_facts::tools::ToolError;
use maka_process::ShellExecutor;

fn rejection(command: &str) -> String {
    let error = maka_process::validate_command(command).unwrap_err();
    match error {
        ToolError::Failed(message) => message,
        other => panic!("expected ToolError::Failed, got {other:?}"),
    }
}

/// No code path (validator, shell JSON schema, or caller) enforces the 64 KiB
/// cap the message claims; a beyond-cap command is accepted, so the message
/// documents a rule that does not exist.
#[test]
fn rejection_message_states_only_the_enforced_policy() {
    for command in ["", "   ", "a\0b"] {
        let message = rejection(command);
        assert!(
            !message.contains("64 KiB"),
            "rejection message documents an unenforced limit: {message}"
        );
    }
}

/// The executor surfaces the same validator message to shell tool callers, so
/// the stale limit reaches users through the real call chain.
#[test]
fn shell_executor_surfaces_the_enforced_policy() {
    let cwd = tempfile::tempdir().unwrap();
    let error = match ShellExecutor::new(cwd.path(), maka_sandbox::Sandbox::Disabled)
        .unwrap()
        .with_login_shell(false)
        .command_pipes("echo\0")
    {
        Ok(_) => panic!("a command with NUL must be rejected"),
        Err(error) => error,
    };
    let message = error.to_string();
    assert!(
        !message.contains("64 KiB"),
        "executor surfaced an unenforced limit: {message}"
    );
    assert!(
        message.contains("nonempty") && message.contains("NUL"),
        "executor message lost the enforced policy: {message}"
    );
}

/// Control: the real policy (nonempty, no NUL) must stay stated in the message.
#[test]
fn rejection_message_keeps_the_enforced_rules() {
    let message = rejection("a\0b");
    assert!(
        message.contains("nonempty") && message.contains("NUL"),
        "message lost the enforced rules: {message}"
    );
}

/// Control: the fix must stay message-only; adding an unadvertised size cap
/// here would reject commands the shell JSON schema (length min = 1, no max)
/// permits, such as large heredocs or generated one-liners.
#[test]
fn command_beyond_the_formerly_claimed_cap_is_still_accepted() {
    assert!(maka_process::validate_command(&"x".repeat(70 * 1024)).is_ok());
}
