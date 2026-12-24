class CreateShop < ActiveRecord::Migration[8.0]
  def change
    create_table :users do |t|
      t.string :name, null: false
      t.string :nick
    end
    create_table :orders do |t|
      t.references :user, null: false, foreign_key: true
      t.decimal :total, null: false
    end
  end
end
