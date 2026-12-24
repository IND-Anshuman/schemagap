class AddCurrency < ActiveRecord::Migration[8.0]
  def change
    add_column :orders, :currency, :string, null: false
  end
end
