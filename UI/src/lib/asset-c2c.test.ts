import assert from "node:assert/strict";
import test from "node:test";
import { generateNniOwnerKeyPair, signNniOwnerChallenge } from "./nni-owner-public-key";
import { amount, area, capacity, draft, listings, payment, scaled, sendSigned, service, sign, summary, total, verify, type Contact, type Terms } from "./asset-c2c";

const seller = generateNniOwnerKeyPair();
const buyer = generateNniOwnerKeyPair();
const owner = seller.public_key;
const post: Terms & Contact = {
  side: "sell", asset: "USD", quantity: "123000000", price: "720000000", fiat: "CNY",
  country: "CN", province: "广东省", city: "深圳市", district: "南山区", method: "telegram", contact: "@sample_01",
};

test("USD listings use exact eight-place units and round only the total", () => {
  assert.equal(scaled("1.23000000"), post.quantity);
  assert.equal(amount("1000000000"),"10");
  assert.equal(amount("0"),"0");
  assert.equal(amount("1"),"0.00000001");
  assert.equal(total(post), "8.86");
  assert.equal(total({quantity: "100000000", price: "500000"}),"0.01");
  for (const bad of ["1e2","0","-2","5.000000001","92233720368.54775808"]) assert.throws(() => scaled(bad));
  assert.throws(() => total({quantity: "1",price: "1"}));
  assert.throws(() => area({...post, country:""}));
  for (const country of ["HK","MO","TW"]) assert.equal(area({...post,country}).country,country);
});
test("Only sales require sellable funds of the matched wallet", () => {
  const reply = {owner, USD: {listed_units:"1", available_units:"123000000"}};
  assert.throws(() => capacity(reply,buyer.public_key));
  assert.throws(() => draft(post));
  assert.throws(() => draft(post,"122999999"));
  assert.equal(draft(post,capacity(reply,owner).available).side,"sell");
  assert.equal(draft({...post,side:"buy"}).side,"buy");
  assert.throws(() => draft({...post,method:"email" as Contact["method"]},"123000000"));
  assert.throws(() => draft({...post,asset:"AIC" as "USD"},"123000000"));
});
test("Signed details bind every public term, expiry, poster and contact", () => {
  const at = 1800000000;
  const proof = sign(owner,seller.private_key,post,at);
  const data = JSON.parse(proof.payload);
  const row = summary(data,at);
  assert.equal(row.expires,at+259200);
  assert.equal(verify(row,proof,at+1).contact,post.contact);
  assert.throws(() => verify(row,proof,row.expires));
  assert.throws(() => verify({...row,quantity:"123000001"},proof,at));
  assert.throws(() => verify(row,{...proof,payload:proof.payload.replace("sample_01","sample_02")},at));
  assert.throws(() => verify(row,{...proof,signature:"0".repeat(128)},at));
  assert.throws(() => sign(owner,buyer.private_key,post,at));
  delete data.expires;
  const payload = JSON.stringify(data);
  const {signature} = signNniOwnerChallenge(seller.private_key,payload);
  const legacy = {...row,expires:at+86400};
  assert.equal(verify(legacy,{payload,signature},at+1).expires,legacy.expires);
  assert.throws(() => verify(row,{payload,signature},at));
});
test("Combined list and manual payment bind the receiving account", () => {
  const sale = JSON.parse(sign(owner,seller.private_key,post).payload);
  const buy = JSON.parse(sign(buyer.public_key,buyer.private_key,{...post,side:"buy"}).payload);
  const response = {items:[sale,buy],next:4};
  assert.deepEqual(listings(response).items.map(v=>v.side),["sell","buy"]);
  assert.throws(() => listings(response,owner));
  assert.equal(payment(sale,owner,buyer.public_key).recipient,buyer.public_key);
  assert.equal(payment(buy,owner,buyer.public_key).recipient,buyer.public_key);
  assert.throws(() => payment(buy,owner,generateNniOwnerKeyPair().public_key));
  assert.throws(() => payment(sale,owner,owner));
  assert.throws(() => payment(sale,buyer.public_key,owner));
});
test("Publishing and withdrawal send signed envelopes only and require acknowledged IDs", async () => {
  const published = sign(owner,seller.private_key,post);
  const data = JSON.parse(published.payload);
  const removed = sign(owner,seller.private_key,data.id);
  const call = service(async (path,init) => {
    assert.equal(path,"/v1/nni/assets/c2c");
    const body = String(init?.body);
    assert.ok(!body.includes(seller.private_key));
    const request = JSON.parse(body);
    assert.deepEqual(Object.keys(request.data).sort(),["payload","signature"]);
    const status = request.operation === "publish" ? "published" : "withdrawn";
    return Response.json({ok:true,data:{status,id:data.id,expires:data.expires}});
  });
  await sendSigned(call,published);
  await sendSigned(call,removed);
  await assert.rejects(() => sendSigned(async()=>({status:"published",id:"other"}),published));
});
