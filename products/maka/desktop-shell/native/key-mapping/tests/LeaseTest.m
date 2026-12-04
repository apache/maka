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

#import "../KeyboardControls.m"
#include <assert.h>

static BOOL active;
MKStatus maka_key_mapping_apply(const MKRule *rules, size_t count) {
    assert(rules && count == 1 && !active);
    active = YES;
    return MK_ACTIVE;
}
void maka_key_mapping_deactivate(void) { active = NO; }
MKStatus maka_key_mapping_status(void) { return active ? MK_ACTIVE : MK_INACTIVE; }
static void observe(const void *context, uint8_t event, uint16_t code, uint8_t modifiers, uint8_t repeat) {
    (void)context; (void)event; (void)code; (void)modifiers; (void)repeat;
}

int main(void) {
    @autoreleasepool {
        uint8_t leaseId[16] = {1}, otherId[16] = {2};
        MKKeyboardButton *lease = (__bridge_transfer id)mk_control_new(Lease, NULL, observe, leaseId);
        MKKeyboardButton *other = (__bridge_transfer id)mk_control_new(Lease, NULL, observe, otherId);
        MKKeyboardButton *review = (__bridge_transfer id)mk_control_new(Mapping, NULL, observe, NULL);
        MKRule rule = {0, 11, MK_CONTROL, MK_COMMAND};
        mk_control_rules(lease, &rule, 1);
        mk_control_rules(other, &rule, 1);
        mk_control_rules(review, &rule, 1);
        mk_control_bind(review, leaseId);
        NSUInteger generation = lease.generation;
        assert([review applyReviewed:review.rules lease:other generation:other.generation] == Cancelled);
        assert([review applyReviewed:review.rules lease:lease generation:generation] == MK_ACTIVE);
        mk_control_bind(review, otherId);
        assert([review applyReviewed:review.rules lease:other generation:other.generation] == Busy);
        mk_control_deactivate(other);
        mk_control_unmount(review);
        assert(active);
        MKKeyboardButton *reopened = (__bridge_transfer id)mk_control_new(Mapping, NULL, observe, NULL);
        mk_control_bind(reopened, leaseId);
        rule.to_key++;
        mk_control_rules(lease, &rule, 1);
        assert(!active);
        rule.to_key--;
        mk_control_rules(lease, &rule, 1);
        assert([reopened applyReviewed:lease.rules lease:lease generation:generation] == Cancelled);
        assert([reopened applyReviewed:lease.rules lease:lease generation:lease.generation] == MK_ACTIVE);
        mk_control_unmount(lease);
        assert(!active && !reopened.lease);
        mk_control_unmount(other);
        mk_control_unmount(reopened);
    }
}
