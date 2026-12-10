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

/// Quote each remote argv entry for the login shell: OpenSSH joins command
/// arguments rather than passing an argv to execve on the remote side.
pub fn quote_command(args: &[&str]) -> String {
    args.iter()
        .map(|arg| format!("'{}'", arg.replace('\'', r"'\''")))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn ssh_command_round_trips_argv_through_login_shell() {
        let args = [
            "",
            "/home/O'Brien/remote root",
            "$HOME; echo this is literal",
            "first\nsecond",
        ];
        let mut command = vec!["printf", r"%s\0"];
        command.extend(args);
        let output = Command::new("sh")
            .args(["-c", &quote_command(&command)])
            .output()
            .unwrap();
        assert!(output.status.success());
        let expected = args.map(|arg| format!("{arg}\0")).concat();
        assert_eq!(output.stdout, expected.as_bytes());
    }
}
