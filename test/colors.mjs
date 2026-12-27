// Fails if a picture is almost one color, as a window that draws nothing is. For the 8-bit PNG files that the
// screenshot tools write.
import { readFileSync } from "node:fs";
import { inflateSync } from "node:zlib";

const file = readFileSync(process.argv[2]);
const width = file.readUInt32BE(16);
const height = file.readUInt32BE(20);
const bytes = { 0: 1, 2: 3, 4: 2, 6: 4 }[file[25]];
// A window that is not drawn yet can come out as a picture with 1 bit, which holds two colors at most.
if (file[24] !== 8 || !bytes || file[28] !== 0) {
  console.log(`${process.argv[2]}: not drawn, a PNG with ${file[24]} bits of color type ${file[25]}`);
  process.exit(1);
}

const parts = [];
for (let at = 8; at < file.length; at += file.readUInt32BE(at) + 12) {
  if (file.toString("latin1", at + 4, at + 8) === "IDAT") parts.push(file.subarray(at + 8, at + 8 + file.readUInt32BE(at)));
}
const data = inflateSync(Buffer.concat(parts));

// Each line is stored as the difference to its neighbors, in one of five ways.
const paeth = (left, up, corner) => {
  const [a, b, c] = [left, up, corner].map((value) => Math.abs(left + up - corner - value));
  if (a <= b && a <= c) return left;
  return b <= c ? up : corner;
};
const predict = [() => 0, (left) => left, (_, up) => up, (left, up) => (left + up) >> 1, paeth];
const stride = width * bytes;
const colors = new Map();
let above = Buffer.alloc(stride);
for (let y = 0; y < height; y++) {
  const start = y * (stride + 1);
  const line = Buffer.from(data.subarray(start + 1, start + 1 + stride));
  for (let x = 0; x < stride; x++) {
    const left = x >= bytes ? line[x - bytes] : 0;
    line[x] += predict[data[start]](left, above[x], x >= bytes ? above[x - bytes] : 0);
  }
  for (let x = 0; x < stride; x += bytes) {
    const color = line.toString("hex", x, x + bytes);
    colors.set(color, (colors.get(color) ?? 0) + 1);
  }
  above = line;
}

const share = Math.max(...colors.values()) / (width * height);
console.log(
  `${process.argv[2]}: ${width}x${height}, ${colors.size} colors, the most common one covers ${(share * 100).toFixed(1)}%`,
);
process.exit(colors.size > 16 && share < 0.995 ? 0 : 1);
