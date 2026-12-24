require "test_helper"

class ShopTest < ActiveSupport::TestCase
  test "an order" do
    user = User.create!(name: "O'Neil", nick: "neil")
    user.orders.create!(total: 9.5)
    assert_equal 1, Order.joins(:user).where(users: { name: "O'Neil" }).where("total >= ?", 5).count
    assert_equal user, User.find_by(nick: "neil")
    user.update!(nick: nil)
    user.destroy!
    assert_equal 0, Order.count
  end
end
