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

use nsh_core::{EventKind, EventPayload, MouseButton, MouseEvent, Point, Points};

pub fn center(app: &nsh_testing::Headless, selector: &str) -> Point<Points> {
    app.screen()
        .layout(selector)
        .unwrap()
        .unwrap()
        .bounds
        .center()
}

pub fn select_cell(app: &mut nsh_testing::Headless, table: &str, cell: &str) {
    app.wait_for(cell).unwrap();
    app.drag_and_hold(cell, Point::default(), Default::default())
        .unwrap();
    let grid = app.screen().id(table).unwrap();
    let nodes = app.screen().layout_nodes();
    let target = nodes.iter().find(|n| n.id == grid).unwrap().parent;
    let origin = nodes.iter().find(|n| n.id == target).unwrap().bounds.origin;
    let point = center(app, cell);
    // Headless drag sends touch end without the desktop's preceding left mouse-up.
    app.engine().control().dispatch_event(
        target,
        EventKind::MouseUp,
        EventPayload::Mouse(MouseEvent::released(
            point - origin,
            point,
            Default::default(),
            MouseButton::Left,
        )),
    );
    app.drop_held().unwrap();
    app.settle();
}
