from django.db import connection
from django.test import TestCase

from shop.models import Order, User


class ShopTest(TestCase):
    def test_order(self):
        user = User.objects.create(name="O'Neil", nick="neil")
        Order.objects.create(user=user, total="9.50")
        self.assertEqual(Order.objects.filter(user__name="O'Neil", total__gte=5).count(), 1)
        self.assertEqual(User.objects.get(nick="neil"), user)
        with connection.cursor() as cursor:
            # "name" is not ambiguous, as long as orders have no name.
            cursor.execute("SELECT name, total FROM shop_order o JOIN shop_user u ON u.id = o.user_id WHERE total > %s", [5])
            self.assertEqual(cursor.fetchone()[0], "O'Neil")
        User.objects.filter(pk=user.pk).update(nick=None)
        user.delete()
        self.assertFalse(Order.objects.exists())
