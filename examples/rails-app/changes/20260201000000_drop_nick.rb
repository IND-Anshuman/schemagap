class DropNick < ActiveRecord::Migration[8.0]
  def change
    remove_column :users, :nick, :string
  end
end
