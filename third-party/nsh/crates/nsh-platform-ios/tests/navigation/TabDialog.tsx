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

import { List, mount, signal, Text, View } from "nsh";
import { createNavStack, Dialog, NavPage, NavStack } from "nsh/base";
import { TabView } from "nsh/mobile";

const rows = Array.from({ length: 40 }, (_, i) => i + 1);

function App() {
  const nav = createNavStack([{ name: "Home" }]);
  const sheet = signal(false);
  const selected = signal(0);
  const closed = signal(0);
  const scrolled = signal(false);
  return (
    <TabView items={[{ title: "Home", icon: "house" }]} selectedIndex={0} style={{ flex: 1 }}>
      <NavStack state={nav} style={{ flex: 1 }}>
        {(route) => (
          <NavPage title={route.name}>
            <View style={{ flex: 1 }}>
              <Text>{`selected:${selected()} closed:${closed()}`}</Text>
              <View style={{ pointerEvents: "box-none" }}>
                <View role="button" onPress={() => sheet.set(true)} style={{ height: 48 }}>
                  <Text>Open sheet</Text>
                </View>
              </View>
              <Dialog open={sheet()} presentation="pageSheet" onOpenChange={({ open }) => sheet.set(open)}
                onClose={() => closed.update((n) => n + 1)} style={{ flex: 1 }}>
                <View style={{ flex: 1 }}>
                  <View role="button" onPress={() => sheet.set(false)} style={{ height: 48 }}>
                    <Text>Close sheet</Text>
                  </View>
                  <Text>{scrolled() ? "Scrolled" : "At top"}</Text>
                  <List testID="sheet-list" each={rows} estimatedItemSize={48} style={{ flex: 1 }}
                    onScroll={({ offset }) => scrolled.set(offset.y > 48)}>
                    {(n) => (
                      <View role="button" onPress={() => { selected.set(n()); sheet.set(false); }} style={{ height: 48 }}>
                        <Text>{`Row ${n()}`}</Text>
                      </View>
                    )}
                  </List>
                </View>
              </Dialog>
            </View>
          </NavPage>
        )}
      </NavStack>
    </TabView>
  );
}

mount(App);
