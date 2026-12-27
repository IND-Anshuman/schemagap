from django.db import migrations, models


# Optional, so it looks harmless. But the old release has a query that joins orders and users and asks for "name".
class Migration(migrations.Migration):
    dependencies = [("shop", "0001_initial")]
    operations = [migrations.AddField("Order", "name", models.TextField(null=True))]
