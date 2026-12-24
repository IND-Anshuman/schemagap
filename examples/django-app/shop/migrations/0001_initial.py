from django.db import migrations, models


class Migration(migrations.Migration):
    initial = True
    dependencies = []
    operations = [
        migrations.CreateModel("User", [
            ("id", models.BigAutoField(primary_key=True)),
            ("name", models.CharField(max_length=50)),
            ("nick", models.CharField(max_length=50, null=True)),
        ]),
        migrations.CreateModel("Order", [
            ("id", models.BigAutoField(primary_key=True)),
            ("total", models.DecimalField(max_digits=8, decimal_places=2)),
            ("user", models.ForeignKey("shop.User", models.CASCADE)),
        ]),
    ]
