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

#pragma once

#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

// Carbon virtual key codes for ANSI letters/digits, space, return, escape,
// tab, delete and arrows. Chords match the four modifier bits exactly.
enum { MK_SHIFT = 1, MK_CONTROL = 2, MK_OPTION = 4, MK_COMMAND = 8 };
typedef struct {
    uint16_t from_key, to_key;
    uint8_t from_modifiers, to_modifiers;
} MKRule;

typedef enum {
    MK_INACTIVE, MK_ACTIVE, MK_PERMISSION_REQUIRED, MK_SECURE_INPUT,
    MK_INVALID_RULES, MK_UNAVAILABLE
} MKStatus;

// Main-thread calls. One owner per active set, enforced by the caller.
// Apply accepts 1..64 rules. Invalid rules leave the active set unmodified.
// Secure Input, lost access or tap interruption requires explicit reactivation.
MKStatus maka_key_mapping_apply(const MKRule *rules, size_t count);
MKStatus maka_key_mapping_status(void);
void maka_key_mapping_deactivate(void);

#ifdef __cplusplus
}
#endif
