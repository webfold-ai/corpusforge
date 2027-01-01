import unittest
from collect_osm import host, sector, classify
class TestPolicy(unittest.TestCase):
    def test_host(self):
        for x in ['https://www.example.com.au/path?q=1','EXAMPLE.COM.AU','https://service.example.org']: self.assertTrue(host(x))
        for x in ['https://facebook.com/example','https://user:pw@example.com','mailto:me@example.com','https://localhost.local','https://10.0.0.1','https://staff.example.com','https://a.example','https://test.example.com','https://x.com/user','hello world','']:
            self.assertIsNone(host(x),x)
    def test_sector(self):
        self.assertEqual(sector({'shop':'supermarket'}),'retail')
        self.assertIsNone(sector({'building':'house','website':'https://foo.au'}))
        self.assertIsNone(sector({'shop':'vacant'}))
        self.assertEqual(sector({'amenity':'school'}),'education')
    def test_cohort(self):
        anchors={'Hobart':(-42.88,147.33),'Launceston':(-41.44,147.14)}
        self.assertEqual(classify({'addr:city':'Hobart'},(-42.88,147.33),anchors),('Hobart','explicit-locality-tag'))
        self.assertEqual(classify({'addr:city':'Hobart'},(-41.44,147.14),anchors),('Launceston','near-town-centre'))
        self.assertEqual(classify({},None,anchors),('Other Tasmania / unassigned','state-extract-only'))
if __name__=='__main__': unittest.main()
