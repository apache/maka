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

import { Canvas, Image, Path2D, resource, type CanvasRenderingContext2D } from 'nsh';
import type { BakaAvatar } from './bakaAppearance';
import type { BakaAvatarPose } from './bakaAvatarMotion';

export const bakaOutlinePath =
  'M 12 2.55 C 13.75 2.55 14.95 3.75 14.95 5.25 C 14.95 6.20 14.60 6.95 14.70 7.50 C 17.35 7.80 18.95 9.15 19.25 10.90 C 20.95 10.80 22.05 11.95 22.05 13.55 C 22.05 15.15 20.85 16.30 19.05 16.15 C 18.25 19.25 15.50 21.10 12.00 21.10 C 8.50 21.10 5.75 19.25 4.95 16.15 C 3.15 16.30 1.95 15.15 1.95 13.55 C 1.95 11.95 3.05 10.80 4.75 10.90 C 5.05 9.15 6.65 7.80 9.30 7.50 C 9.40 6.95 9.05 6.20 9.05 5.25 C 9.05 3.75 10.25 2.55 12.00 2.55 Z';

type Preset = Extract<BakaAvatar, { kind: 'preset' }>;
type Context = CanvasRenderingContext2D;

export const avatarPalettes = {
  sky: ['#b8d8f4', '#6794c9', '#527fb5', '#4a73a5'],
  coral: ['#f3c2ac', '#d2846e', '#c16f59', '#ae6450'],
  mint: ['#b3dabd', '#6ca684', '#568e70', '#42795c'],
  amber: ['#f4d7a0', '#cfa05b', '#bc8745', '#9b6c32'],
  grape: ['#cec6ef', '#8d82c4', '#7b6fb4', '#685c9c'],
  teal: ['#afe0dc', '#5c9ea3', '#47878e', '#35717b'],
  berry: ['#efbecb', '#c57e91', '#b0697d', '#985669'],
  slate: ['#c5d5e4', '#7b8ea3', '#677f98', '#536b85'],
} satisfies Record<Preset['color'], [string, string, string, string]>;

const shapes = {
  classic: {
    body: bakaOutlinePath,
    shine: 'M10.6 5.3 Q10.8 4.1 12 4.1 M6.8 10.7 Q7.5 9.5 9.3 9.2',
    eyeY: 14.35,
  },
  cloud: {
    body: 'M6.4 20 C0.1 20 0 11.9 4.6 10.7 C4.1 6.4 8 3.1 11.8 4.6 Q14.2 5.5 15.1 8 C18 6.8 20.9 9.1 20.4 12 C24.7 14.5 22 20.4 18 20 Q14.7 21.6 12 20 Q9 21.5 6.4 20 Z',
    shine: 'M6.6 9.2 Q7.2 5.9 10.1 6.1 M3.7 15 Q3.9 13.6 5.4 13',
    eyeY: 14.3,
  },
  ghost: {
    body: 'M3.5 12 C3.5 6.4 7 2.7 12 2.7 C17 2.7 20.4 6.3 20.4 11.5 Q20.2 16.6 22 18.6 C22.6 20.4 20.2 22.3 18.4 21.2 L16.7 20 Q15.9 19.4 15 20.3 Q12.1 23.9 9.4 20.5 Q8.4 19.3 7.2 20.4 C4.5 23.1 1.3 21.5 2.3 18.3 Q3.6 15.2 3.5 12 Z',
    shine: 'M6.1 9.2 Q7 5.9 10 5',
    eyeY: 11.9,
  },
  cat: {
    body: 'M3.4 10.9 Q2.3 1.2 5.6 3.1 L9.6 6.2 Q12 5.6 14.4 6.2 L18.4 3.1 Q21.7 1.2 20.6 10.9 C24.8 18.8 18.6 21.6 12 21.6 C5.4 21.6 -0.8 18.8 3.4 10.9 Z',
    shine: 'M5.4 10.8 Q6.2 9.3 8 8.9',
    eyeY: 13.2,
  },
  sprout: {
    body: 'M12 8.4 C16.4 8.4 21 11 21 16 C21 20.3 16.9 22 12 22 C7.1 22 3 20.3 3 16 C3 11 7.6 8.4 12 8.4 Z',
    shine: 'M5.6 13.9 Q6.7 11.7 9 11',
    eyeY: 15.6,
  },
  pebble: {
    body: 'M2 15.8 C2 11 7.3 4.1 13.9 4.1 C18.5 4.1 19.2 8 21.2 12 C24.1 18 19.6 21 13.6 21 C6.6 21 2 20.1 2 15.8 Z',
    shine: 'M6.1 11 Q8.5 7.2 12.4 6.4 M15.1 6.5 L15.5 6.7',
    eyeY: 14.2,
  },
  flower: {
    body: 'M8.4 5.7 C9.2 0.2 14.8 0.2 15.6 5.7 C20.6 3 23.9 8.4 19.3 12 C23.9 15.6 20.6 21 15.6 18.3 C14.8 23.8 9.2 23.8 8.4 18.3 C3.4 21 0.1 15.6 4.7 12 C0.1 8.4 3.4 3 8.4 5.7 Z',
    shine: 'M10.9 4.5 Q11.2 3.7 12 3.7 M4.9 8.6 Q5.2 7.7 6.2 7.7',
    eyeY: 12,
  },
  robot: {
    body: 'M10 2 H14 V5 H12.8 V7 H19 V9 H21 V12 H23 V17 H21 V19 H19 V21 H5 V19 H3 V17 H1 V12 H3 V9 H5 V7 H11.2 V5 H10 Z',
    shine: 'M6 8.6 H10 M12 8.6 H12.4',
    eyeY: 14.4,
  },
} satisfies Record<Preset['shape'], { body: string; shine: string; eyeY: number }>;

const paths = new Map<string, Path2D>();

function path(data: string) {
  let cached = paths.get(data);
  if (!cached) {
    cached = new Path2D(data);
    paths.set(data, cached);
  }
  return cached;
}

export function oval(cx: Context, x: number, y: number, rx: number, ry = rx) {
  cx.beginPath();
  cx.ellipse(x, y, rx, ry, 0, 0, Math.PI * 2);
  cx.fill();
}

export function drawBakaFace(
  cx: Context,
  value: Preset,
  frame: BakaAvatarPose,
  rippleColor: string,
) {
  if (frame.rippleAlpha > 0.01) {
    cx.save();
    cx.globalAlpha = frame.rippleAlpha;
    cx.strokeStyle = rippleColor;
    cx.lineWidth = 1.25;
    cx.beginPath();
    cx.arc(12, 12, 9 + frame.rippleProgress * 7, 0, Math.PI * 2);
    cx.stroke();
    cx.restore();
  }
  cx.save();
  cx.translate(12 + frame.dx, 12.6 + frame.dy);
  cx.rotate(frame.tiltRad);
  cx.scale(frame.scaleX, frame.scaleY);
  cx.translate(-12, -12.6);
  face(cx, value, frame);
  cx.restore();
}

export function face(cx: Context, avatar: Preset, pose: BakaAvatarPose) {
  const { shape, color } = avatar;
  const { body, shine, eyeY } = shapes[shape];
  const [light, middle, shade, edge] = avatarPalettes[color];
  const robot = shape === 'robot';
  const ink = '#142134';
  const gradient = cx.createLinearGradient(10, 3, 14, 22);
  gradient.addColorStop(0, light);
  gradient.addColorStop(0.6, middle);
  gradient.addColorStop(1, shade);
  cx.fillStyle = gradient;
  cx.strokeStyle = edge;
  cx.lineJoin = robot ? 'miter' : 'round';
  cx.lineCap = 'round';
  cx.lineWidth = 1.05;
  cx.fill(path(body));
  cx.stroke(path(body));
  cx.strokeStyle = '#ffffff9c';
  cx.stroke(path(shine));

  if (shape === 'cat') {
    cx.fillStyle = edge;
    cx.fill(path('M4.7 5 L7.6 7.1 L4.8 8.8 Z M19.3 5 L16.4 7.1 L19.2 8.8 Z'));
    cx.strokeStyle = ink;
    cx.lineWidth = 0.85;
    cx.stroke(path('M10.4 16 Q11.2 17.3 12 15.9 Q12.8 17.3 13.6 16'));
  } else if (shape === 'sprout') {
    const leaves = path(
      'M12 9 C9.2 8.1 5.4 8.8 4.8 3.2 C9.4 2.7 11.4 5.1 12 7 C12.5 3.3 15.6 1.4 19.6 1.9 C19 6.5 16.5 8.4 12 9 Z',
    );
    cx.fillStyle = '#a3bf97';
    cx.strokeStyle = '#577a64';
    cx.fill(leaves);
    cx.stroke(leaves);
    cx.lineWidth = 0.8;
    cx.stroke(path('M8.3 5.8 L12 8.6 L16.2 4.8'));
  } else if (shape === 'flower') {
    cx.fillStyle = '#f6dc9c';
    cx.strokeStyle = edge;
    cx.lineWidth = 0.8;
    oval(cx, 12, 12, 6.35, 5.9);
    cx.stroke();
  } else if (robot) {
    cx.fillStyle = '#211e35';
    const panel = path('M6 10.5 H18 V11.8 H19.3 V17.2 H18 V18.5 H6 V17.2 H4.7 V11.8 H6 Z');
    cx.fill(panel);
  }

  for (const side of [-1, 1]) {
    if (!robot) {
      cx.fillStyle = '#f2988d99';
      oval(cx, 12 + side * (shape === 'flower' ? 4.3 : 5.1), eyeY + 1.9, 1.18, 0.65);
    }
    cx.save();
    cx.translate(12 + side * 2.95 + pose.eyeX, eyeY + pose.eyeY);
    const eye = robot ? light : ink;
    cx.fillStyle = eye;
    if (pose.eyeStyle === 'alert') cx.rotate(-side * 0.38);
    if (pose.eyeStyle === 'happy') {
      cx.strokeStyle = eye;
      cx.lineWidth = 1.4;
      cx.stroke(path('M-1.3 0.3 Q0 -1.9 1.3 0.3'));
    } else {
      const height = pose.eyeStyle === 'alert' ? 0.86 : 1.67 * pose.eyeOpen;
      if (robot) cx.fillRect(-1.16, -height, 2.32, height * 2);
      else oval(cx, 0, 0, 1.28, height);
      if (!robot && height > 1.3) {
        cx.fillStyle = '#ffffffc9';
        oval(cx, -0.32, -0.6, 0.43);
      }
    }
    cx.restore();
  }
}

export function drawAvatarStill(
  cx: Context,
  src: string,
  size: number,
  image: { width: number; height: number },
) {
  const scale = size / Math.min(image.width, image.height);
  const w = image.width * scale;
  const h = image.height * scale;
  cx.drawImage(src, (size - w) / 2, (size - h) / 2, w, h);
}

export function AvatarStillImage(props: { src: string; size: number }) {
  // NSH Image autoplays animated sources. Canvas draws the first frame.
  const dimensions = resource(
    () => props.src,
    (src) => Image.getSize(src),
  );
  return (
    <Canvas
      style={{ width: props.size, height: props.size }}
      draw={(cx) => {
        const size = dimensions();
        if (!size) return;
        drawAvatarStill(cx, props.src, props.size, size);
      }}
    />
  );
}
