from django.db import models


class User(models.Model):
    name = models.CharField(max_length=50)
    nick = models.CharField(max_length=50, null=True)


class Order(models.Model):
    user = models.ForeignKey(User, models.CASCADE)
    total = models.DecimalField(max_digits=8, decimal_places=2)
