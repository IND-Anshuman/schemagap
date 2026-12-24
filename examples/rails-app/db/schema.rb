ActiveRecord::Schema[8.0].define(version: 2026_01_01_000000) do
  create_table "orders", force: :cascade do |t|
    t.bigint "user_id", null: false
    t.decimal "total", null: false
    t.index ["user_id"], name: "index_orders_on_user_id"
  end

  create_table "users", force: :cascade do |t|
    t.string "name", null: false
    t.string "nick"
  end

  add_foreign_key "orders", "users"
end
