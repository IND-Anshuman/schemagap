import { afterAll, beforeEach, expect, test } from "vitest";
import { PrismaPg } from "@prisma/adapter-pg";
import { PrismaClient } from "../generated/client";
const db = new PrismaClient({ adapter: new PrismaPg({ connectionString: process.env.DATABASE_URL! }) });
beforeEach(async () => { await db.order.deleteMany(); await db.user.deleteMany(); });
afterAll(() => db.$disconnect());
const ann = { name: "Ann O'Neil\n\\", email: "a@x.io", tags: ["a,b", 'q"', "it's"], avatar: Buffer.from([0, 1, 39, 255]) };
test("creates and reads a user", async () => {
  const u = await db.user.create({ data: ann });
  const r = await db.user.findUnique({ where: { email: "a@x.io" } });
  expect(r).toMatchObject({ id: u.id, nick: null, tags: ann.tags });
});
test("orders", async () => {
  const u = await db.user.create({ data: { ...ann, orders: { create: [{ total: 5, meta: { k: ["日本", null] } }, { total: 9 }] } }, include: { orders: true } });
  expect(u.orders).toHaveLength(2);
  expect(await db.order.count({ where: { total: { gte: 6 } } })).toBe(1);
  await db.$transaction([db.user.update({ where: { id: u.id }, data: { nick: "annie" } }), db.order.deleteMany({ where: { userId: u.id } })]);
});
test("upsert", async () => {
  for (const n of ["one", "two"]) await db.user.upsert({ where: { email: "u@x.io" }, create: { name: n, email: "u@x.io" }, update: { name: n } });
  expect(await db.user.count()).toBe(1);
});
